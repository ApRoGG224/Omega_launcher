use omega_core::crash_diagnosis::duplicates;
use crate::state::{active_lang, load_or_init_settings, show_toast};
use crate::{ConsoleActions, ConsoleState, GeminiState, HudActions, HudState, MainWindow};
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
    Disable(Vec<duplicates::Duplicate>),
    Java(crash_diagnosis::JavaChange),
    FabricApi,
    Dependency(omega_core::download::CrashDependency),
}

#[derive(Default)]
struct CrashSession {
    run: Option<Arc<CrashRun>>,
    change: Option<Repair>,
    analyzed: bool,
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
        session.analyzed = false;
        if let Some(task) = session.cloud_task.take() {
            task.abort();
        }
        let cs = ui.global::<ConsoleState>();
        cs.set_crash_revision(cs.get_crash_revision().wrapping_add(1));
        cs.set_crash_title("".into());
        cs.set_evidence_open(false);
        cs.set_cloud_review(false);
        cs.set_crash_diagnosis("".into());
        cs.set_crash_evidence("".into());
        cs.set_crash_repair("".into());
        cs.set_duplicate_files(Default::default());
        cs.set_duplicate_index(0);
        cs.set_crash_busy(false);
        cs.set_cloud_busy(false);
        cs.set_cloud_signals("".into());
        cs.set_cloud_advice("".into());
        cs.set_cloud_error("".into());
    }

    pub fn show(&self, ui: &MainWindow, run: Arc<CrashRun>, status: &str, lang: Lang) {
        if self.0.lock().unwrap().run.as_ref().is_some_and(|previous| Arc::ptr_eq(previous, &run)) {
            return;
        }
        self.clear(ui);
        let title = tr(lang, "Збій збірки", "Сбой сборки", "Instance crashed");
        ui.global::<ConsoleState>()
            .set_crash_title(format!("{title} · {} ({status})", run.name).into());
        self.0.lock().unwrap().run = Some(run);
    }
}

fn continue_gemini(ui: &MainWindow) {
    if ui.global::<ConsoleState>().get_cloud_review() && ui.global::<GeminiState>().get_auto_send() {
        ui.global::<ConsoleActions>().invoke_analyze_crash_in_cloud();
    }
}

fn repair_label(change: &Repair, lang: Lang) -> String {
    match change {
        Repair::Disable(files) => format!("{} · {}", files[0].id,
            tr(lang, "Вимкнути вибраний файл", "Отключить выбранный файл", "Disable selected file")),
        Repair::Java(change) => format!("Java {} → {} · {}", change.current, change.target, change.path),
        Repair::Ram(change) => format!("RAM · {} MB → {} MB", change.before_mb, change.after_mb),
        Repair::Dependency(plan) => format!(
            "{} {}", tr(lang, "Встановити", "Установить", "Install"), plan.filename
        ),
        Repair::FabricApi => tr(
            lang,
            "Відновити сумісну Fabric API",
            "Восстановить совместимую Fabric API",
            "Restore compatible Fabric API",
        ).to_owned(),
    }
}

fn explain(diagnosis: &Diagnosis, lang: Lang) -> String {
    if diagnosis.finding == Finding::JavaVersion {
        if let Some((required, current)) = crash_diagnosis::bytecode_versions(&diagnosis.evidence) {
            return match lang {
                Lang::Ru => format!("Запущена Java {current}. Для этого класса нужна Java {required} или новее. Проверьте путь к Java в настройках сборки."),
                Lang::Uk => format!("Запущено Java {current}. Для цього класу потрібна Java {required} або новіша. Перевірте шлях до Java у налаштуваннях збірки."),
                Lang::En => format!("Java {current} is running. This class requires Java {required} or later. Check the Java path in instance settings."),
            };
        }
    }
    if let Some(details) = crash_diagnosis::fabric_dependency(&diagnosis.evidence) {
        let dependency = if details.dependency == "fabric-api" { "Fabric API" } else { details.dependency };
        let requirement = if details.requirement == "any version" {
            dependency.to_owned()
        } else {
            format!("{dependency} ({})", details.requirement)
        };
        let source = format!("{} {}", details.mod_name, details.mod_version);
        return match lang {
            Lang::Ru => format!("{source} требует {requirement}. Зависимость отсутствует."),
            Lang::Uk => format!("{source} потребує {requirement}. Залежність відсутня."),
            Lang::En => format!("{source} requires {requirement}. The dependency is missing."),
        };
    }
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
    }.to_owned()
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
    if omega_core::download::has_enabled_crash_dependency(&root, "fabric-api") {
        return None;
    }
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
    let account = crate::gemini_account::wire(ui, data_dir);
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
                        win.global::<ConsoleActions>().invoke_analyze_crash(false);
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
        actions.on_analyze_crash(move |manual| {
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
                if session.analyzed {
                    if manual && session.change.is_none() && !cs.get_cloud_signals().is_empty()
                        && cs.get_cloud_advice().is_empty()
                    {
                        cs.set_cloud_review(true);
                        drop(session);
                        continue_gemini(&win);
                    }
                    return;
                }
                session.ticket = session.ticket.wrapping_add(1);
                (run, session.ticket)
            };
            cs.set_crash_busy(true);
            cs.set_crash_diagnosis("".into());
            cs.set_crash_evidence("".into());
            cs.set_crash_repair("".into());
            cs.set_duplicate_files(Default::default());
            cs.set_duplicate_index(0);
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
                    let change = if diagnosis.finding == Finding::MissingDependency
                        && run.loader.eq_ignore_ascii_case("fabric")
                        && log
                            .lines()
                            .chain(report.lines())
                            .any(crash_diagnosis::missing_fabric_api)
                    {
                        Some(Repair::FabricApi)
                    } else if diagnosis.finding == Finding::DuplicateMods {
                        root.and_then(|root| duplicates::candidates(&root, &run.loader).ok())
                            .filter(|files| files.len() >= 2)
                            .map(Repair::Disable)
                    } else if diagnosis.finding == Finding::JavaVersion {
                        root.and_then(|root| {
                            crash_diagnosis::propose_java_change(&root, &run.version, &diagnosis.evidence)
                        }).map(Repair::Java)
                    } else {
                        root.filter(|root| {
                            diagnosis.finding == Finding::JavaHeap
                                && !crash_diagnosis::has_config_backup(root)
                        })
                        .and_then(|root| {
                            crash_diagnosis::propose_ram_increase(&root, settings.ram_mb).ok()
                        })
                        .map(Repair::Ram)
                    };
                    let mut signals = String::new();
                    if change.is_none() {
                        signals = crash_cloud::shareable_signals(&log, &report);
                        if let Some(dependency) = crash_diagnosis::fabric_dependency(&diagnosis.evidence) {
                            signals.push_str(&format!("\nMissing dependency: {}", dependency.dependency));
                        }
                        if !signals.is_empty() {
                            let version = run.version.as_str();
                            if version.len() <= 64 && version.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte)) {
                                signals.push_str(&format!("\nMinecraft {version}"));
                            }
                            let loader = run.loader.to_ascii_lowercase();
                            if matches!(loader.as_str(), "fabric" | "forge" | "neoforge" | "quilt" | "vanilla") {
                                signals.push_str(&format!("\nLoader: {loader}"));
                            }
                        }
                    }
                    let mut explanation = explain(&diagnosis, lang);
                    if run.instance_id.starts_with("inst_transfer_") {
                        if let Ok(plan) = omega_core::instance_transfer::Plan::history(&dir, &run.instance_id) {
                            let skipped = plan.rows().iter().filter(|r| r.reason.is_some()).count();
                            if skipped > 0 {
                                let label = tr(lang, "Пропущено під час переносу", "Пропущено при переносе", "Skipped in transfer");
                                explanation.push_str(&format!(" {label} · {skipped}."));
                            }
                        }
                    }
                    (lang, explanation, diagnosis, change, signals)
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
                        Ok((lang, explanation, diagnosis, change, signals)) => {
                            session.analyzed = true;
                            cs.set_cloud_review(manual && !signals.is_empty());
                            cs.set_crash_diagnosis(explanation.into());
                            cs.set_cloud_signals(signals.into());
                            cs.set_crash_evidence(diagnosis.evidence.into());
                            if let Some(change) = change.as_ref() {
                                cs.set_crash_repair(repair_label(change, lang).into());
                            }
                            if let Some(Repair::Disable(files)) = &change {
                                let prompt = tr(lang, "Виберіть дублікат", "Выберите дубликат", "Choose duplicate");
                                let mut labels = vec![slint::SharedString::from(prompt)];
                                labels.extend(files.iter().map(|file| {
                                    slint::SharedString::from(format!("{} · {}", file.name, file.version))
                                }));
                                cs.set_duplicate_files(std::rc::Rc::new(slint::VecModel::from(labels)).into());
                                cs.set_duplicate_index(0);
                            }
                            session.change = change;
                            drop(session);
                            if manual {
                                continue_gemini(&win);
                            }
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
            cs.set_cloud_review(false);
            cs.set_cloud_error("".into());
        });
    }
    {
        let ui = ui.as_weak();
        let panel = panel.clone();
        let dir = data_dir.to_owned();
        actions.on_analyze_crash_in_cloud(move || {
            let Some(win) = ui.upgrade() else { return };
            let cs = win.global::<ConsoleState>();
            let signals = cs.get_cloud_signals().to_string();
            if signals.is_empty() || !cs.get_cloud_review() || cs.get_cloud_busy() || cs.get_crash_busy() {
                return;
            }
            let mut session = panel.0.lock().unwrap();
            let Some(run) = session.run.clone() else { return };
            if session.change.is_some() {
                return;
            }
            session.ticket = session.ticket.wrapping_add(1);
            let ticket = session.ticket;
            cs.set_cloud_error("".into());
            cs.set_cloud_busy(true);
            let ui = win.as_weak();
            let callback_panel = panel.clone();
            let account = account.clone();
            let dir = dir.clone();
            let task = tokio::spawn(async move {
                let lang = active_lang(&dir);
                let result = async {
                    let (token, project) = account.credentials(&dir).await?;
                    let reply = crash_cloud::ask_gemini(&token, &project, &signals, lang.code()).await;
                    let answer = match reply {
                        Err(crash_cloud::AskError::ExpiredToken) => {
                            account.expire_access_token(&token);
                            let (token, project) = account.credentials(&dir).await?;
                            crash_cloud::ask_gemini(&token, &project, &signals, lang.code()).await
                        }
                        result => result,
                    }.map_err(crash_cloud::AskError::message)?;
                    let change = validate_gemini_action(&dir, &run, &answer).await;
                    Ok::<_, String>((answer.advice, change))
                }.await;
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
                        Ok((advice, change)) => {
                            cs.set_cloud_review(false);
                            cs.set_cloud_advice(advice.into());
                            if let Some(change) = change {
                                cs.set_crash_repair(repair_label(&change, lang).into());
                                session.change = Some(change);
                            }
                        }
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
                if let Some(Repair::Disable(files)) = &session.change {
                    let index = win.global::<ConsoleState>().get_duplicate_index();
                    if index < 1 || index as usize > files.len() {
                        return;
                    }
                }
                let Some(change) = session.change.take() else {
                    return;
                };
                session.analyzed = false;
                (run, change)
            };
            let cs = win.global::<ConsoleState>();
            let selected = cs.get_duplicate_index();
            cs.set_crash_repair("".into());
            cs.set_duplicate_files(Default::default());
            cs.set_duplicate_index(0);
            cs.set_crash_fix_busy(true);
            let dir = dir.clone();
            let ui = win.as_weak();
            tokio::spawn(async move {
                let id = run.instance_id.clone();
                let disables_mod = matches!(change, Repair::Disable(_));
                let switches_java = matches!(change, Repair::Java(_));
                let installs_mod = matches!(change, Repair::FabricApi | Repair::Dependency(_));
                let result = match change {
                    Repair::Disable(files) => {
                        let worker_id = id.clone();
                        let worker_dir = dir.clone();
                        let loader = run.loader.clone();
                        tokio::task::spawn_blocking(move || {
                            let root = checked_root(&worker_dir, &worker_id)?;
                            duplicates::disable(&root, &loader, &files[selected as usize - 1])
                        })
                        .await
                        .unwrap_or_else(|err| Err(err.to_string()))
                    }
                    Repair::Java(change) => {
                        let worker_id = id.clone();
                        let worker_dir = dir.clone();
                        tokio::task::spawn_blocking(move || {
                            let root = checked_root(&worker_dir, &worker_id)?;
                            crash_diagnosis::apply_java_change(&root, &change)
                        })
                        .await
                        .unwrap_or_else(|err| Err(err.to_string()))
                    }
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
                    Repair::FabricApi => restore_fabric_api(&dir, &run).await,
                    Repair::Dependency(plan) => install_dependency(&dir, &run, plan).await,
                };
                let lang = active_lang(&dir);
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = ui.upgrade() else { return };
                    win.global::<ConsoleState>().set_crash_fix_busy(false);
                    match result {
                        Ok(()) => {
                            show_toast(
                                &win,
                                if disables_mod {
                                    tr(lang, "Дублікат вимкнено", "Дубликат отключён", "Duplicate disabled")
                                } else if switches_java {
                                    tr(lang, "Java змінено", "Java изменена", "Java updated")
                                } else if installs_mod {
                                    tr(
                                        lang,
                                        "Залежність встановлено",
                                        "Зависимость установлена",
                                        "Dependency installed",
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
                        Err(err) => {
                            win.global::<ConsoleActions>().invoke_analyze_crash(false);
                            show_toast(&win, err, true);
                        }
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
                    use crash_diagnosis::LastRepair;
                    match crash_diagnosis::last_repair(&root)? {
                        LastRepair::Duplicate => { duplicates::undo(&root)?; }
                        LastRepair::Settings => crash_diagnosis::undo_config_change(&root)?,
                        LastRepair::Dependency => {
                            let conn = omega_core::db::init_db(&worker_dir)?;
                            omega_core::download::undo_crash_dependency(&conn, &root, &id)?;
                        }
                    }
                    Ok::<_, String>(())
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
                                    "Виправлення скасовано",
                                    "Исправление отменено",
                                    "Repair undone",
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

async fn validate_gemini_action(
    dir: &Path,
    run: &Arc<CrashRun>,
    answer: &crash_cloud::Answer,
) -> Option<Repair> {
    let action = answer.action.as_ref()?;
    let worker_dir = dir.to_owned();
    let worker_run = run.clone();
    let evidence = tokio::task::spawn_blocking(move || {
        let root =
            crash_diagnosis::validate_instance_root(&worker_dir, &worker_run.instance_id).ok()?;
        let log = worker_run.log.lock().unwrap().snapshot();
        let report = crash_diagnosis::recent_report(&root.join("minecraft"), worker_run.started);
        Some((root, log, report))
    })
    .await
    .ok()
    .flatten()?;
    let (root, log, report) = evidence;
    let mut lines = log.lines().chain(report.lines());
    match action {
        crash_cloud::Action::InstallDependency if run.loader.eq_ignore_ascii_case("fabric") => {
            let id = answer.dependency_id.as_deref()?;
            let supported =
                lines
                    .filter_map(crash_diagnosis::fabric_dependency)
                    .any(|requirement| {
                        requirement.dependency == id && requirement.requirement == "any version"
                    });
            if supported {
                omega_core::download::resolve_crash_dependency(id, &run.version, &root)
                    .await
                    .ok()
                    .map(Repair::Dependency)
            } else {
                None
            }
        }
        crash_cloud::Action::IncreaseHeap
            if lines.any(|line| line.contains("java.lang.OutOfMemoryError: Java heap space")) =>
        {
            let dir = dir.to_owned();
            tokio::task::spawn_blocking(move || {
                let settings = load_or_init_settings(&dir);
                if crash_diagnosis::has_config_backup(&root) {
                    return None;
                }
                crash_diagnosis::propose_ram_increase(&root, settings.ram_mb)
                    .ok()
                    .map(Repair::Ram)
            })
            .await
            .ok()
            .flatten()
        }
        _ => None,
    }
}

async fn restore_fabric_api(dir: &Path, run: &CrashRun) -> Result<(), String> {
    let root = crash_diagnosis::validate_instance_root(dir, &run.instance_id)?;
    let plan =
        omega_core::download::resolve_crash_dependency("fabric-api", &run.version, &root).await?;
    install_dependency(dir, run, plan).await
}

async fn install_dependency(
    dir: &Path,
    run: &CrashRun,
    plan: omega_core::download::CrashDependency,
) -> Result<(), String> {
    let dir = dir.to_owned();
    let id = run.instance_id.clone();
    let version = run.version.clone();
    let apply = move |plan, bytes: Option<Vec<u8>>| -> Result<bool, String> {
        let root = checked_root(&dir, &id)?;
        let conn = omega_core::db::init_db(&dir)?;
        let unchanged = omega_core::db::load_instances(&conn)?
            .iter()
            .any(|instance| {
                instance.id == id
                    && instance.mc_version == version
                    && instance.loader.eq_ignore_ascii_case("fabric")
            });
        if !unchanged {
            return Err("The instance version or loader changed.".into());
        }
        if omega_core::download::reenable_crash_dependency(&conn, &root, &id, &plan)? {
            return Ok(true);
        }
        if let Some(bytes) = bytes {
            omega_core::download::apply_crash_dependency(&conn, &root, &id, &plan, &bytes)?;
            return Ok(true);
        }
        Ok(false)
    };
    let check_local = apply.clone();
    let local_plan = plan.clone();
    if tokio::task::spawn_blocking(move || check_local(local_plan, None))
        .await
        .map_err(|error| error.to_string())??
    {
        return Ok(());
    }
    let bytes = omega_core::download::download_repair_jar(&plan).await?;
    tokio::task::spawn_blocking(move || apply(plan, Some(bytes)))
        .await
        .map_err(|error| error.to_string())??;
    Ok(())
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
