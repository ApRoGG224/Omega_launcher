use crate::{
    bridge_instances::{format_ram, refresh_instances_list},
    state::{format_bytes_human, pick_folder_native, show_toast},
    CatalogState, ConsoleState, HudState, I18n, InstancesActions, InstancesState, MainWindow,
    TransferRow,
};
use omega_core::{
    i18n::{tr, Lang},
    instance_creation::{InstanceTemplate, ICONS},
    instance_transfer::{self, Alternatives, PendingTransfer, Plan, Reason},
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
    alternatives: Option<Arc<Alternatives>>,
    stop: Arc<AtomicBool>,
}

thread_local! {
    static PENDING: RefCell<Option<PendingTransfer>> = const { RefCell::new(None) };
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

fn display_name(path: &str, game: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    let file = file.strip_suffix(".disabled").unwrap_or(file);
    let stem = file
        .strip_suffix(".jar")
        .or_else(|| file.strip_suffix(".zip"))
        .unwrap_or(file);
    let mut parts = Vec::new();
    for part in stem.split(['-', '_', '+', ' ']).filter(|v| !v.is_empty()) {
        let version = part.strip_prefix("mc").unwrap_or(part);
        if !game.is_empty() && version == game {
            continue;
        }
        if !parts.is_empty()
            && matches!(
                part.to_ascii_lowercase().as_str(),
                "fabric" | "forge" | "neoforge" | "quilt"
            )
        {
            continue;
        }
        parts.push(part);
    }
    let split = parts
        .iter()
        .position(|v| {
            v.trim_start_matches('v')
                .starts_with(|c: char| c.is_ascii_digit())
        })
        .unwrap_or(parts.len());
    let mut title = parts[..split].join("-");
    for part in &parts[split..] {
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(part);
    }
    if title.is_empty() {
        title = stem.to_owned();
    }
    if !game.is_empty() && title != game {
        title.push(' ');
        title.push_str(game);
    }
    title
}

fn kind_label(l: Lang, kind: &str) -> &'static str {
    match kind {
        "mods" => "Mod",
        "resourcepacks" | "texturepacks" => tr(l, "Ресурспак", "Ресурспак", "Resource pack"),
        "shaderpacks" => tr(l, "Шейдер", "Шейдер", "Shader"),
        "saves" => tr(l, "Світ", "Мир", "World"),
        _ => tr(l, "Файл", "Файл", "File"),
    }
}

#[test]
fn transfer_titles_hide_paths_and_preserve_versions() {
    assert_eq!(
        display_name("mods/fabric-api-0.170.0+26.4.1.jar", "26.4.1"),
        "fabric-api 0.170.0 26.4.1"
    );
    assert_eq!(
        display_name("collective-26.4.1-9.7.jar", "26.4.1"),
        "collective 9.7 26.4.1"
    );
    assert_eq!(
        display_name("mods/clay-soldiers-1.6.4.jar.disabled", "26.4.1"),
        "clay-soldiers 1.6.4 26.4.1"
    );
    assert_eq!(display_name("shaderpacks/Soft_Light.zip", ""), "Soft-Light");
}

fn refresh(w: &MainWindow, plan: &Plan) {
    let st = w.global::<InstancesState>();
    let l = lang(w);
    let q = st.get_transfer_query().trim().to_lowercase();
    let filter = st.get_transfer_filter();
    let category = st.get_transfer_category();
    st.set_original_count(plan.original_count() as i32);
    st.set_transfer_manual(plan.has_manual_changes());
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
        let kind = r.path.split('/').next().unwrap_or_default();
        if !category.is_empty() && category.as_str() != kind {
            continue;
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
            let label = if r.detail == "manual" {
                tr(l, "Встановлено вручну", "Установлено вручную", "Installed manually")
            } else if plan.already_present(r)
                || (plan.mode_is_history() && !st.get_transfer_rechecked())
            {
                tr(l, "Встановлено", "Установлено", "Installed")
            } else if plan.jar_preview_ready() && kind == "mods" && !r.path.ends_with(".disabled") {
                tr(l, "Перевірено", "Проверено", "Verified")
            } else if r.reuse {
                tr(l, "Копія", "Копия", "Copy")
            } else {
                tr(l, "Завантажити", "Скачать", "Download")
            };
            let mut desc = format!("{label} · {}", format_bytes_human(file.size));
            if file.channel == "beta" || file.channel == "alpha" {
                desc.push_str(&format!(" · {}", file.channel));
            }
            desc
        } else {
            reason(l, r.reason.unwrap()).to_owned()
        };
        let mut description = description;
        if r.path.ends_with(".disabled") {
            description.push_str(tr(l, " · Вимкнено", " · Отключён", " · Disabled"));
        }
        let title = r.release.as_ref().map_or_else(
            || display_name(&r.path, ""),
            |f| display_name(&f.filename, plan.target_version()),
        );
        if !q.is_empty()
            && ![&r.path, &title, &description, &r.detail]
                .iter()
                .any(|v| v.to_lowercase().contains(&q))
            && !r.release.as_ref().is_some_and(|f| {
                [&f.filename, &f.project, &f.id]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&q))
            })
        {
            continue;
        }
        rows.push(TransferRow {
            index: i as i32,
            path: title.into(),
            kind: kind_label(l, kind).into(),
            description: description.into(),
            skipped,
            dependency: r.dependency,
            excluded: r.reason == Some(Reason::Excluded),
        });
    }
    let originals = plan.rows().len() - deps as usize;
    for (i, world) in plan.worlds().iter().enumerate() {
        count += i32::from(world.selected);
        if (!category.is_empty() && category != "saves")
            || filter == 3
            || (filter == 1 && !world.selected)
            || (filter == 2 && world.selected)
            || !world.name.to_lowercase().contains(&q)
        {
            continue;
        }
        let description = if world.selected {
            format!(
                "{} · {}",
                tr(l, "Архів", "Архив", "Archive"),
                format_bytes_human(world.size)
            )
        } else {
            reason(l, Reason::Excluded).into()
        };
        rows.push(TransferRow {
            index: (originals + i) as i32,
            path: world.name.as_str().into(),
            kind: kind_label(l, "saves").into(),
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
    st.set_jar_preview_available(plan.can_preview_jars());
    st.set_jar_preview_ready(plan.jar_preview_ready());
    st.set_jar_replacement(plan.preview_replacement().unwrap_or_default().into());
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
    st.set_transfer_undo_confirm(false);
    st.set_transfer_history(false);
    st.set_transfer_rechecked(false);
    st.set_transfer_review(true);
    st.set_transfer_category("".into());
    st.set_transfer_filter(0);
    st.set_transfer_query("".into());
    st.set_transfer_ready(false);
    st.set_transfer_rows(ModelRc::default());
    run(w, data, Request::Analyze(source, t, folder));
}

enum Request {
    Find(usize, String, bool, bool),
    Choose(Arc<Alternatives>, usize),
    Analyze(String, InstanceTemplate, Option<String>),
    History(String),
    Undo,
    Recheck,
    PreviewJars,
    Install,
}

enum Outcome {
    Options(Alternatives),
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
    let pending_id = st.get_resuming_transfer().to_string();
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
                            if !pending_id.is_empty() {
                                plan.restore_choices(&dir, &pending_id, &signal).await?;
                            }
                            Ok(Outcome::Ready(plan))
                        }
                        Request::Find(i, key, beta, alpha) => previous
                            .ok_or("Missing plan")?
                            .alternatives(i, &key, beta, alpha, &signal)
                            .await
                            .map(Outcome::Options),
                        Request::Choose(list, i) => previous
                            .ok_or("Missing plan")?
                            .choose(&list, i, &signal)
                            .await
                            .map(Outcome::Ready),
                        Request::History(id) => Plan::history(&dir, &id).map(Outcome::Ready),
                        Request::Undo => previous.ok_or("Missing plan")?
                            .undo_update(&dir, &signal)
                            .map(|i| Outcome::Installed(i.name)),
                        Request::Recheck => previous
                            .ok_or("Missing report")?
                            .recheck(&dir, &signal)
                            .await
                            .map(Outcome::Ready),
                        Request::PreviewJars => previous
                            .ok_or("Missing plan")?
                            .preview_jars(&dir, &signal)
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
                    load_pending(&w, data.clone(), None, false);
                    show_toast(&w, format!("{label} · {name}"), false);
                }
                _ if stop.load(Ordering::Acquire) => {
                    w.global::<InstancesActions>().invoke_transfer_back()
                }
                Ok(Outcome::Options(options)) => {
                    let items: Vec<slint::SharedString> = options
                        .releases()
                        .iter()
                        .map(|r| {
                            format!(
                                "{} · {} · {}",
                                r.channel,
                                display_name(&r.filename, &st.get_create_version()),
                                format_bytes_human(r.size)
                            )
                            .into()
                        })
                        .collect();
                    st.set_release_options(ModelRc::new(VecModel::from(items)));
                    SESSION.with_borrow_mut(|s| s.alternatives = Some(Arc::new(options)));
                }
                Ok(Outcome::Ready(plan)) => {
                    st.set_release_index(-1);
                    st.set_release_options(Default::default());
                    SESSION.with_borrow_mut(|s| s.alternatives = None);
                    st.set_transfer_undo_confirm(false);
                    st.set_transfer_undo_files(ModelRc::new(VecModel::from(
                        plan.undo_files().iter().map(|s| slint::SharedString::from(s.as_str())).collect::<Vec<_>>()
                    )));
                    st.set_transfer_rechecked(recheck);
                    refresh(&w, &plan);
                    SESSION.with_borrow_mut(|s| s.plan = Some(Arc::new(plan)));
                    st.set_transfer_ready(true);
                }
                Err(e) => {
                    st.set_create_error(e.into());
                    load_pending(&w, data.clone(), None, false);
                }
            }
        });
    });
}

fn load_pending(ui: &MainWindow, data: PathBuf, remove: Option<String>, notify: bool) {
    let weak = ui.as_weak();
    ui.global::<InstancesState>().set_checking_draft(true);
    tokio::task::spawn_blocking(move || {
        let result = remove
            .map_or(Ok(()), |id| instance_transfer::discard_pending(&data, &id))
            .and_then(|()| instance_transfer::pending_transfers(&data));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            let st = w.global::<InstancesState>();
            st.set_checking_draft(false);
            match result {
                Ok(drafts) => {
                    let draft = drafts.into_iter().next();
                    if notify && draft.is_some() {
                        show_toast(
                            &w,
                            tr(
                                lang(&w),
                                "У «Збірках» є незавершене перенесення",
                                "В «Сборках» есть незавершённый перенос",
                                "Unfinished transfer in Instances",
                            ),
                            false,
                        );
                    }
                    st.set_pending_transfer(
                        draft
                            .as_ref()
                            .map_or_else(Default::default, |d| d.template.name.as_str().into()),
                    );
                    PENDING.set(draft);
                }
                Err(error) => show_toast(&w, error, true),
            }
        });
    });
}

pub fn wire(ui: &MainWindow, data: PathBuf) {
    let actions = ui.global::<InstancesActions>();
    load_pending(ui, data.clone(), None, true);
    let dir = data.clone();
    let weak = ui.as_weak();
    actions.on_pending_action(move |remove| {
        let Some(w) = weak.upgrade() else { return };
        let Some(draft) = PENDING.with_borrow(Clone::clone) else {
            return;
        };
        let st = w.global::<InstancesState>();
        if blocked(&w) || st.get_checking_draft() || st.get_create_busy() {
            return;
        }
        if remove {
            load_pending(&w, dir.clone(), Some(draft.id), false);
            return;
        }
        st.set_search_query("".into());
        st.set_selected_folder_id("all".into());
        refresh_instances_list(&w, &dir);
        let actions = w.global::<InstancesActions>();
        actions.invoke_open_transfer(draft.source.clone().into());
        if !st.get_create_modal_open() || st.get_transfer_source() != draft.source {
            show_toast(
                &w,
                tr(
                    lang(&w),
                    "Джерело не знайдено",
                    "Исходная сборка не найдена",
                    "Source instance missing",
                ),
                true,
            );
            return;
        }
        st.set_resuming_transfer(draft.id.into());
        st.set_create_name(draft.template.name.into());
        st.set_create_version(draft.template.version.into());
        st.set_create_loader(draft.template.loader.into());
        st.set_create_icon(draft.template.icon.into());
        st.set_create_ram_mb(draft.template.ram_mb as i32);
        st.set_archive_worlds(draft.archives);
        format_ram(&st);
        let folder = draft.folder.unwrap_or_else(|| "all".into());
        if let Some(i) = st.get_folders().iter().position(|f| f.id == folder) {
            actions.invoke_select_create_folder(i as i32);
        } else {
            st.set_create_error(
                tr(
                    lang(&w),
                    "Виберіть папку",
                    "Выберите папку",
                    "Choose a folder",
                )
                .into(),
            );
            return;
        }
        actions.invoke_reveal_create_version();
        actions.invoke_submit_create_instance();
    });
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
                    && !st.get_create_busy()
                    && st.get_resuming_transfer().is_empty()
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
        st.set_transfer_category("".into());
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
        st.set_release_index(-1);
        st.set_release_options(Default::default());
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
                w.global::<InstancesState>().set_create_error(Default::default());
                plan.toggle(index as usize);
                refresh(&w, plan);
            }
        });
    });
    let weak = ui.as_weak();
    actions.on_inspect_releases(move |index| {
        let Some(w) = weak.upgrade() else { return };
        let st = w.global::<InstancesState>();
        if st.get_create_busy() {
            return;
        }
        st.set_release_index(index);
        st.set_create_error("".into());
        st.set_release_options(Default::default());
        st.set_beta_releases(false);
        st.set_alpha_releases(false);
        SESSION.with_borrow_mut(|s| {
            s.alternatives = None;
            if let Some(plan) = &s.plan {
                st.set_release_project(plan.project_id(index as usize).unwrap_or_default().into());
                let title = plan
                    .rows()
                    .get(index as usize)
                    .map(|row| display_name(&row.path, ""))
                    .unwrap_or_default();
                st.set_release_info(title.into());
            }
        });
    });
    let weak = ui.as_weak();
    let dir = data.clone();
    actions.on_find_releases(move || {
        let Some(w) = weak.upgrade() else { return };
        let st = w.global::<InstancesState>();
        if st.get_create_busy() {
            return;
        }
        st.set_release_options(Default::default());
        SESSION.with_borrow_mut(|s| s.alternatives = None);
        run(
            &w,
            dir.clone(),
            Request::Find(
                st.get_release_index() as usize,
                st.get_release_project().to_string(),
                st.get_beta_releases(),
                st.get_alpha_releases(),
            ),
        );
    });
    let weak = ui.as_weak();
    let dir = data.clone();
    actions.on_choose_release(move |index| {
        let Some(w) = weak.upgrade() else { return };
        let Some(list) = SESSION.with_borrow(|s| s.alternatives.clone()) else {
            return;
        };
        run(&w, dir.clone(), Request::Choose(list, index as usize));
    });
    let weak = ui.as_weak();
    actions.on_select_category(move |kind, include| {
        let Some(w) = weak.upgrade() else { return };
        SESSION.with_borrow_mut(|s| {
            if let Some(plan) = s.plan.as_mut().and_then(Arc::get_mut) {
                w.global::<InstancesState>().set_create_error(Default::default());
                plan.select_group(&kind, include);
                refresh(&w, plan);
            }
        });
    });
    let weak = ui.as_weak();
    let preview_dir = data.clone();
    actions.on_preview_jars(move || {
        let Some(w) = weak.upgrade() else { return };
        if !blocked(&w) && w.global::<InstancesState>().get_transfer_ready() {
            run(&w, preview_dir.clone(), Request::PreviewJars);
        }
    });
    let weak = ui.as_weak();
    actions.on_transfer_confirm(move || {
        let Some(w) = weak.upgrade() else { return };
        if !blocked(&w) && w.global::<InstancesState>().get_transfer_ready() {
            let st = w.global::<InstancesState>();
            let request = if st.get_transfer_undo_confirm() && st.get_transfer_history() {
                Request::Undo
            } else if st.get_transfer_history() && !st.get_transfer_rechecked() {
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
