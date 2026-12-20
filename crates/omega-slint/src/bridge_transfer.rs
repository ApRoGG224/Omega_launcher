use crate::{
    bridge_instances::{format_ram, refresh_instances_list},
    state::{format_bytes_human, pick_folder_native, show_toast},
    CatalogState, ConsoleState, HudState, I18n, InstancesActions, InstancesState, MainWindow,
    TransferRow,
};
use omega_core::{
    i18n::{tr, Lang},
    instance_creation::{InstanceTemplate, ICONS},
    instance_transfer::{Plan, Reason},
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::RefCell,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

#[derive(Default)]
struct Session {
    plan: Option<Arc<Plan>>,
    stop: Arc<AtomicBool>,
}

thread_local! {
    static SESSION: RefCell<Session> = RefCell::default();
}

fn lang(w: &MainWindow) -> Lang {
    Lang::from_code(w.global::<I18n>().get_lang_code().as_str())
}

pub(crate) fn reason(l: Lang, r: Reason) -> &'static str {
    match r {
        Reason::Unknown => tr(
            l,
            "Проєкт не знайдено",
            "Проект не найден",
            "Unknown project",
        ),
        Reason::Missing => tr(
            l,
            "Файл відсутній",
            "Файл отсутствует",
            "Missing source file",
        ),
        Reason::NoVersion => tr(
            l,
            "Немає стабільного випуску",
            "Нет стабильного выпуска",
            "No stable release",
        ),
        Reason::Loader => tr(
            l,
            "Несумісний завантажувач",
            "Несовместимый загрузчик",
            "Incompatible loader",
        ),
        Reason::Dependency => tr(
            l,
            "Потрібна залежність",
            "Нужна зависимость",
            "Missing dependency",
        ),
        Reason::Conflict => tr(l, "Конфлікт", "Конфликт", "Conflict"),
        Reason::Network => tr(
            l,
            "Не вдалося перевірити",
            "Не удалось проверить",
            "Could not verify",
        ),
        Reason::RateLimited => tr(l, "Ліміт запитів", "Лимит запросов", "Rate limited"),
        Reason::Restricted => tr(
            l,
            "Немає перевіреного файлу",
            "Нет проверенного файла",
            "No verified download",
        ),
        Reason::Excluded => tr(l, "Виключено", "Исключено", "Excluded"),
        Reason::Unsupported => tr(
            l,
            "Потрібна ручна перевірка",
            "Нужна ручная проверка",
            "Manual review required",
        ),
    }
}

fn refresh(w: &MainWindow, plan: &Plan) {
    let st = w.global::<InstancesState>();
    let l = lang(w);
    let q = st.get_transfer_query().trim().to_lowercase();
    let filter = st.get_transfer_filter();
    st.set_transfer_new(plan.additions() as i32);
    let mut rows = vec![];
    let mut count = 0;
    let mut deps = 0;
    for (i, r) in plan.rows().iter().enumerate() {
        let skipped = r.reason.is_some();
        if r.dependency {
            deps += 1;
        } else if !skipped {
            count += 1;
        }
        if match filter {
            1 => skipped || r.dependency,
            2 => !skipped,
            3 => !r.dependency,
            _ => false,
        } {
            continue;
        }
        let description = if let Some(file) = &r.release {
            let label = if plan.already_present(r)
                || (plan.mode_is_history() && !st.get_transfer_rechecked())
            {
                tr(l, "Встановлено", "Установлено", "Installed")
            } else if r.reuse {
                tr(l, "Копія", "Копия", "Copy")
            } else {
                tr(l, "Завантажити", "Скачать", "Download")
            };
            format!(
                "{label} · {} · {} · {} · {}",
                file.filename,
                file.project,
                file.id,
                format_bytes_human(file.size)
            )
        } else {
            format!("{} {}", reason(l, r.reason.unwrap()), r.detail)
        };
        if !q.is_empty()
            && !r.path.to_lowercase().contains(&q)
            && !description.to_lowercase().contains(&q)
        {
            continue;
        }
        rows.push(TransferRow {
            index: i as i32,
            path: r.path.clone().into(),
            description: description.into(),
            skipped,
            dependency: r.dependency,
            excluded: r.reason == Some(Reason::Excluded),
        });
    }
    let originals = plan.rows().len() - deps as usize;
    for (i, world) in plan.worlds().iter().enumerate() {
        count += i32::from(world.selected);
        if filter == 3
            || (filter == 1 && !world.selected)
            || (filter == 2 && world.selected)
            || !world.name.to_lowercase().contains(&q)
        {
            continue;
        }
        let description = if world.selected {
            format!(
                "world-backups/{}.zip · {}",
                world.name,
                format_bytes_human(world.size)
            )
        } else {
            reason(l, Reason::Excluded).into()
        };
        rows.push(TransferRow {
            index: (originals + i) as i32,
            path: format!("saves/{}", world.name).into(),
            description: description.into(),
            skipped: !world.selected,
            excluded: !world.selected,
            dependency: false,
        });
    }
    st.set_transfer_count(count);
    st.set_transfer_deps(deps);
    st.set_transfer_total((originals + plan.worlds().len()) as i32);
    st.set_transfer_size(
        format!(
            "{} {}  ·  {} {}",
            tr(l, "Завантажити", "Скачать", "Download"),
            format_bytes_human(plan.bytes(true)),
            tr(l, "На диску", "На диске", "On disk"),
            format_bytes_human(plan.bytes(false))
        )
        .into(),
    );
    st.set_transfer_platform(plan.platform.clone().into());
    st.set_transfer_rows(ModelRc::new(VecModel::from(rows)));
}

fn blocked(w: &MainWindow) -> bool {
    let cat = w.global::<CatalogState>();
    let busy = w.get_is_game_running()
        || w.global::<HudState>().get_game_launching()
        || cat.get_cart_installing()
        || cat.get_detail_installing()
        || w.global::<InstancesState>().get_updating_mods()
        || w.global::<ConsoleState>().get_crash_fix_busy();
    if busy {
        show_toast(
            w,
            tr(
                lang(w),
                "Дочекайтеся завершення гри або встановлення",
                "Дождитесь завершения игры или установки",
                "Wait for the game or installation to finish",
            )
            .to_string(),
            true,
        );
    }
    busy
}

pub fn analyze(w: &MainWindow, data: PathBuf, t: InstanceTemplate, folder: Option<String>) {
    if blocked(w) {
        return;
    }
    let st = w.global::<InstancesState>();
    let source = st.get_transfer_source().to_string();
    st.set_transfer_history(false);
    st.set_transfer_rechecked(false);
    st.set_transfer_review(true);
    st.set_transfer_filter(0);
    st.set_transfer_query("".into());
    st.set_transfer_ready(false);
    st.set_transfer_rows(ModelRc::default());
    run(w, data, Request::Analyze(source, t, folder));
}

enum Request {
    Analyze(String, InstanceTemplate, Option<String>),
    History(String),
    Recheck,
    Install,
}

enum Outcome {
    Ready(Plan),
    Installed(String),
}

fn run(w: &MainWindow, data: PathBuf, request: Request) {
    let st = w.global::<InstancesState>();
    if st.get_create_busy() {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let previous = SESSION.with_borrow_mut(|s| {
        if matches!(request, Request::Analyze(..) | Request::History(_)) {
            s.plan = None;
        }
        s.stop = stop.clone();
        s.plan.clone()
    });
    st.set_create_error("".into());
    st.set_create_busy(true);
    let archive_worlds = st.get_archive_worlds();
    let recheck = matches!(request, Request::Recheck);
    st.set_transfer_installing(matches!(request, Request::Install));
    let weak = w.as_weak();
    let dir = data.clone();
    let signal = stop.clone();
    tokio::spawn(async move {
        // Hashing and archive verification also run off the async workers.
        let result = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(async {
                let job = async {
                    match request {
                        Request::Analyze(source, t, folder) => {
                            let mut plan = Plan::analyze(&dir, source, t, folder, &signal).await?;
                            if archive_worlds {
                                plan.include_world_archives(&dir, &signal)?;
                            }
                            Ok(Outcome::Ready(plan))
                        }
                        Request::History(id) => Plan::history(&dir, &id).map(Outcome::Ready),
                        Request::Recheck => previous
                            .ok_or("Missing report")?
                            .recheck(&dir, &signal)
                            .await
                            .map(Outcome::Ready),
                        Request::Install => previous
                            .ok_or("Missing plan")?
                            .install(&dir, &signal)
                            .await
                            .map(|i| Outcome::Installed(i.name)),
                    }
                };
                let cancel = async {
                    while !signal.load(Ordering::Acquire) {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                };
                tokio::select! {
                    out = job => out,
                    _ = cancel => Err("Cancelled".into()),
                }
            })
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if !SESSION.with_borrow(|s| Arc::ptr_eq(&s.stop, &stop)) {
                return;
            }
            let st = w.global::<InstancesState>();
            st.set_create_busy(false);
            st.set_transfer_installing(false);
            match result {
                Ok(Outcome::Installed(name)) => {
                    let label = if st.get_transfer_history() {
                        tr(
                            lang(&w),
                            "Копію оновлено",
                            "Копия обновлена",
                            "Copy updated",
                        )
                    } else {
                        tr(lang(&w), "Копію створено", "Копия создана", "Copy created")
                    };
                    w.global::<InstancesActions>().invoke_transfer_back();
                    w.global::<InstancesActions>().invoke_close_create_modal();
                    st.set_selected_folder_id("all".into());
                    st.set_search_query("".into());
                    refresh_instances_list(&w, &data);
                    show_toast(&w, format!("{label} · {name}"), false);
                }
                _ if stop.load(Ordering::Acquire) => {
                    w.global::<InstancesActions>().invoke_transfer_back()
                }
                Ok(Outcome::Ready(plan)) => {
                    st.set_transfer_rechecked(recheck);
                    refresh(&w, &plan);
                    SESSION.with_borrow_mut(|s| s.plan = Some(Arc::new(plan)));
                    st.set_transfer_ready(true);
                }
                Err(e) => st.set_create_error(e.into()),
            }
        });
    });
}

pub fn wire(ui: &MainWindow, data: PathBuf) {
    let actions = ui.global::<InstancesActions>();
    ui.global::<InstancesState>()
        .on_trim_name(|text| text.trim().into());
    let weak = ui.as_weak();
    let dir = data.clone();
    actions.on_open_transfer(move |id| {
        let Some(w) = weak.upgrade() else { return };
        if blocked(&w) {
            return;
        }
        let st = w.global::<InstancesState>();
        let Some(inst) = st.get_instances().iter().find(|i| i.id == id) else {
            return;
        };
        let actions = w.global::<InstancesActions>();
        if st.get_editor_open() {
            actions.invoke_close_editor();
        }
        actions.invoke_open_create_modal();
        st.set_archive_worlds(false);
        st.set_transfer_source(id.clone());
        st.set_transfer_name(inst.name);
        st.set_transfer_from(inst.mc_version.clone());
        st.set_create_name("".into());
        st.set_create_version(inst.mc_version);
        st.set_create_loader(inst.loader);
        if ICONS.contains(&inst.icon.as_str()) {
            st.set_create_icon(inst.icon);
        }
        let index = st
            .get_folders()
            .iter()
            .position(|f| f.id == inst.group_name)
            .unwrap_or_default();
        actions.invoke_select_create_folder(index as i32);
        actions.invoke_reveal_create_version();
        st.set_version_search("".into());
        actions.invoke_search_versions("".into());
        let dir = dir.clone();
        let weak = w.as_weak();
        let initial_ram = st.get_create_ram_input();
        let generation = Arc::new(AtomicBool::new(false));
        SESSION.with_borrow_mut(|s| s.stop = generation.clone());
        tokio::task::spawn_blocking(move || {
            let mb = omega_core::instances_edit::get_instance_config(&dir, id.as_str())
                .ok()
                .and_then(|cfg| cfg.max_memory_mb)
                .unwrap_or_else(|| crate::state::load_or_init_settings(&dir).ram_mb);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(w) = weak.upgrade() else { return };
                let st = w.global::<InstancesState>();
                if st.get_create_modal_open()
                    && st.get_create_ram_input() == initial_ram
                    && st.get_transfer_source() == id
                    && SESSION.with_borrow(|s| Arc::ptr_eq(&s.stop, &generation))
                {
                    st.set_create_ram_mb(mb.clamp(512, st.get_create_ram_limit() as u32) as i32);
                    format_ram(&st);
                }
            });
        });
    });
    let weak = ui.as_weak();
    let history_dir = data.clone();
    actions.on_transfer_history(move || {
        let Some(w) = weak.upgrade() else { return };
        let st = w.global::<InstancesState>();
        if st.get_create_busy() {
            return;
        }
        let id = st.get_editor_instance_id().to_string();
        st.set_transfer_name(st.get_editor_instance_name());
        st.set_transfer_from(st.get_editor_instance_version());
        st.set_transfer_history(true);
        st.set_transfer_rechecked(false);
        st.set_transfer_ready(false);
        st.set_transfer_query("".into());
        st.set_transfer_filter(0);
        st.set_transfer_rows(ModelRc::default());
        w.global::<InstancesActions>().invoke_close_editor();
        st.set_transfer_review(true);
        run(&w, history_dir.clone(), Request::History(id));
    });
    let weak = ui.as_weak();
    actions.on_transfer_back(move || {
        let Some(w) = weak.upgrade() else { return };
        let st = w.global::<InstancesState>();
        if st.get_create_busy() {
            return;
        }
        SESSION.with_borrow_mut(|s| *s = Session::default());
        st.set_transfer_review(false);
        st.set_transfer_ready(false);
        st.set_create_error("".into());
        st.set_transfer_rows(ModelRc::default());
    });
    actions.on_transfer_cancel(|| SESSION.with_borrow(|s| s.stop.store(true, Ordering::Release)));
    let weak = ui.as_weak();
    actions.on_transfer_refresh(move || {
        if let Some(w) = weak.upgrade() {
            SESSION.with_borrow(|s| {
                if let Some(plan) = &s.plan {
                    refresh(&w, plan)
                }
            });
        }
    });
    let weak = ui.as_weak();
    actions.on_transfer_toggle(move |index| {
        let Some(w) = weak.upgrade() else { return };
        if w.global::<InstancesState>().get_create_busy() {
            return;
        }
        SESSION.with_borrow_mut(|s| {
            if let Some(plan) = s.plan.as_mut().and_then(Arc::get_mut) {
                plan.toggle(index as usize);
                refresh(&w, plan);
            }
        });
    });
    let weak = ui.as_weak();
    actions.on_transfer_confirm(move || {
        let Some(w) = weak.upgrade() else { return };
        if !blocked(&w) && w.global::<InstancesState>().get_transfer_ready() {
            let st = w.global::<InstancesState>();
            let request = if st.get_transfer_history() && !st.get_transfer_rechecked() {
                Request::Recheck
            } else {
                Request::Install
            };
            run(&w, data.clone(), request);
        }
    });
    let weak = ui.as_weak();
    actions.on_transfer_export(move || {
        let Some(plan) = SESSION.with_borrow(|s| s.plan.clone()) else {
            return;
        };
        let weak = weak.clone();
        tokio::task::spawn_blocking(move || {
            let Some(folder) = pick_folder_native("Omega · TXT / JSON") else {
                return;
            };
            let result = plan.export(&folder);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = weak.upgrade() {
                    match result {
                        Ok(()) => show_toast(
                            &w,
                            tr(lang(&w), "Звіт збережено", "Отчёт сохранён", "Report saved"),
                            false,
                        ),
                        Err(e) => show_toast(&w, e, true),
                    }
                }
            });
        });
    });
}
