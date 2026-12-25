use crate::{
    bridge_instances::refresh_instances_list,
    bridge_transfer::reason,
    state::{active_lang, copy_to_clipboard, show_toast},
    InstancesActions, InstancesState, MainWindow, ShareActions, ShareLinkEntry, ShareState,
};
use omega_core::{
    db,
    i18n::{tr, Lang},
    instance_creation::TEMPLATE_PREFIX,
    instance_transfer::share::{self, Draft, Preview},
    supabase::{SupabaseClient, SupabaseConfig},
    versions::VersionCatalog,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

type Catalog = Arc<Mutex<VersionCatalog>>;
#[derive(Default)]
struct Session {
    stop: Arc<AtomicBool>,
    draft: Option<Arc<Draft>>,
    preview: Option<Arc<Preview>>,
}

thread_local! {
    static CURRENT: RefCell<Session> = RefCell::default();
}

fn reset() {
    CURRENT.with_borrow_mut(|s| {
        s.stop.store(true, Ordering::Release);
        *s = Session::default();
    });
}

pub fn is_link(raw: &str) -> bool {
    raw.len() <= 2100
        && !raw.chars().any(char::is_control)
        && (raw.starts_with(TEMPLATE_PREFIX) || share::link_id(raw).is_ok())
}

fn client() -> Result<SupabaseClient, String> {
    SupabaseConfig::load(None)
        .map(SupabaseClient::new)
        .ok_or_else(|| "Supabase is not configured".into())
}

async fn access(client: &SupabaseClient, data: &Path, lang: Lang) -> Result<String, String> {
    let missing = tr(
        lang,
        "Увійдіть в Omega",
        "Войдите в Omega",
        "Sign in to Omega",
    );
    let saved = SupabaseClient::load_saved_session(&db::init_db(data)?).ok_or(missing)?;
    let current = client
        .ensure_valid_session(&saved)
        .await
        .map_err(|_| missing)?;
    let conn = db::init_db(data)?;
    let active = SupabaseClient::load_saved_session(&conn).ok_or(missing)?;
    if saved.user_id != active.user_id || active.access_token != saved.access_token {
        return Err(missing.into());
    }
    if saved.access_token != current.access_token {
        SupabaseClient::save_session(&conn, Some(&current))?;
    }
    Ok(current.access_token)
}

fn model(lines: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        lines
            .into_iter()
            .map(SharedString::from)
            .collect::<Vec<_>>(),
    ))
}

fn copy(win: &MainWindow, link: String, lang: Lang) {
    if share::link_id(&link).is_err() {
        return;
    }
    win.global::<ShareState>().set_link(link.clone().into());
    let weak = win.as_weak();
    tokio::task::spawn_blocking(move || {
        if copy_to_clipboard(&link) {
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = weak.upgrade() {
                    show_toast(
                        &w,
                        tr(
                            lang,
                            "Посилання скопійовано",
                            "Ссылка скопирована",
                            "Link copied",
                        ),
                        false,
                    );
                }
            });
        }
    });
}

enum Action {
    Prepare(String, VersionCatalog),
    Publish(Arc<Draft>, u32),
    Manage(Option<String>),
}
enum Outcome {
    Draft(Draft),
    Published(String),
    Links(Vec<share::ActiveLink>),
}

async fn perform(
    action: Action,
    data: &Path,
    lang: Lang,
    stop: &AtomicBool,
) -> Result<Outcome, String> {
    let client = client()?;
    let token = access(&client, data, lang).await?;
    if stop.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    match action {
        Action::Prepare(id, catalog) => Ok(Outcome::Draft(
            Draft::prepare(data, &id, &catalog, stop).await?,
        )),
        Action::Publish(draft, days) => Ok(Outcome::Published(
            draft.publish(&client, &token, days).await?,
        )),
        Action::Manage(link) => {
            if let Some(link) = link {
                share::revoke(&client, &token, &link).await?;
            }
            Ok(Outcome::Links(share::mine(&client, &token).await?))
        }
    }
}

fn run(win: &MainWindow, data: PathBuf, action: Action) {
    let st = win.global::<ShareState>();
    if st.get_busy() || !st.get_open() {
        return;
    }
    st.set_managing(matches!(action, Action::Manage(_)));
    st.set_writing(matches!(
        action,
        Action::Publish(..) | Action::Manage(Some(_))
    ));
    st.set_busy(true);
    st.set_error("".into());
    st.set_link("".into());
    st.set_links(Default::default());
    let weak = win.as_weak();
    let stop = CURRENT.with_borrow(|s| s.stop.clone());
    tokio::task::spawn_blocking(move || {
        let lang = active_lang(&data);
        let result =
            tokio::runtime::Handle::current().block_on(perform(action, &data, lang, &stop));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if stop.load(Ordering::Acquire) {
                return;
            }
            let st = w.global::<ShareState>();
            st.set_busy(false);
            st.set_writing(false);
            match result {
                Err(err) => st.set_error(err.into()),
                Ok(Outcome::Draft(draft)) => {
                    let mut rows = vec![format!(
                        "{} · {}   /   {} · {}",
                        tr(lang, "Доступно", "Доступно", "Available"),
                        draft.included.len(),
                        tr(lang, "Пропущено", "Пропущено", "Omitted"),
                        draft.skipped.len()
                    )];
                    rows.extend(draft.skipped.iter().map(|file| format!("– {file}")));
                    rows.extend(draft.included.iter().map(|file| format!("+ {file}")));
                    st.set_files(model(rows));
                    st.set_prepared(true);
                    st.set_name(draft.name().into());
                    CURRENT.with_borrow_mut(|s| s.draft = Some(Arc::new(draft)));
                }
                Ok(Outcome::Published(link)) => copy(&w, link, lang),
                Ok(Outcome::Links(entries)) => {
                    let entries = entries
                        .into_iter()
                        .map(|entry| ShareLinkEntry {
                            name: entry.name.into(),
                            link: format!("{}{}", share::PREFIX, entry.id).into(),
                            date: entry.expires_at.into(),
                        })
                        .collect::<Vec<_>>();
                    st.set_links(ModelRc::new(VecModel::from(entries)));
                }
            }
        });
    });
}

pub fn inspect(win: &MainWindow, link: String, catalog: Catalog) {
    let st = win.global::<InstancesState>();
    st.set_import_inspecting(true);
    let weak = win.as_weak();
    let stop = CURRENT.with_borrow(|s| s.stop.clone());
    let data = omega_core::util::app_data_dir();
    tokio::task::spawn_blocking(move || {
        let lang = active_lang(&data);
        let catalog = catalog.lock().unwrap().clone();
        let result = tokio::runtime::Handle::current()
            .block_on(async { Preview::inspect(&client()?, &link, &catalog, &stop).await });
        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = weak.upgrade() else { return };
            let st = win.global::<InstancesState>();
            if stop.load(Ordering::Acquire)
                || !st.get_import_modal_open()
                || st.get_import_inspected_path() != link
            {
                return;
            }
            st.set_import_inspecting(false);
            match result {
                Err(error) => st.set_import_error(error.into()),
                Ok(preview) => {
                    let total = preview
                        .rows()
                        .iter()
                        .filter(|r| r.release.is_some())
                        .count();
                    let mut lines = vec![format!(
                        "{} · {total}   /   {} · {}",
                        tr(lang, "До встановлення", "К установке", "To install"),
                        tr(
                            lang,
                            "Локальні файли автора",
                            "Локальные файлы автора",
                            "Local files omitted"
                        ),
                        preview.omitted()
                    )];
                    for row in preview.rows() {
                        lines.push(match &row.release {
                            Some(r) => format!("+ {} · {} · {}", row.path, r.project, r.id),
                            None => format!(
                                "– {} · {}",
                                row.path,
                                reason(
                                    lang,
                                    row.reason
                                        .unwrap_or(omega_core::instance_transfer::Reason::Unknown)
                                )
                            ),
                        });
                    }
                    win.global::<ShareState>().set_import_files(model(lines));
                    st.set_import_summary_name(preview.template.name.as_str().into());
                    st.set_import_summary_format("Omega Share".into());
                    st.set_import_summary_loader(preview.template.loader.as_str().into());
                    st.set_import_summary_version(preview.template.version.as_str().into());
                    st.set_import_summary_ram(preview.template.ram_mb as i32);
                    st.set_import_icon(preview.template.icon.as_str().into());
                    st.set_import_has_summary(true);
                    CURRENT.with_borrow_mut(|s| s.preview = Some(Arc::new(preview)));
                }
            }
        });
    });
}

pub fn install(win: &MainWindow, data: PathBuf, link: String) {
    let st = win.global::<InstancesState>();
    let (Some(preview), stop) = CURRENT.with_borrow(|s| (s.preview.clone(), s.stop.clone())) else {
        return;
    };
    st.set_import_busy(true);
    let weak = win.as_weak();
    tokio::task::spawn_blocking(move || {
        let result = tokio::runtime::Handle::current()
            .block_on(async { preview.install(&client()?, &data, &link, &stop).await });
        let lang = active_lang(&data);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            let st = w.global::<InstancesState>();
            st.set_import_busy(false);
            match result {
                Ok(created) => {
                    w.global::<InstancesActions>().invoke_close_import_modal();
                    refresh_instances_list(&w, &data);
                    if !created.selected {
                        st.set_retry_select_id(created.id.into());
                    }
                    show_toast(
                        &w,
                        if created.selected {
                            tr(
                                lang,
                                "Збірку створено",
                                "Сборка создана",
                                "Instance created",
                            )
                        } else {
                            tr(
                                lang,
                                "Повторіть вибір збірки",
                                "Повторите выбор сборки",
                                "Retry instance selection",
                            )
                        },
                        !created.selected,
                    );
                }
                Err(error) => st.set_import_error(error.into()),
            }
        });
    });
}

pub fn wire(ui: &MainWindow, data: PathBuf, catalog: Catalog) {
    let weak = ui.as_weak();
    ui.global::<InstancesActions>().on_reset_import(move || {
        let Some(w) = weak.upgrade() else { return };
        let st = w.global::<InstancesState>();
        if st.get_import_busy() {
            return;
        }
        reset();
        st.set_import_error("".into());
        st.set_import_has_summary(false);
        st.set_import_inspecting(false);
        st.set_import_inspected_path("".into());
        w.global::<ShareState>()
            .set_import_files(Default::default());
    });
    let actions = ui.global::<ShareActions>();
    let weak = ui.as_weak();
    actions.on_open(move || {
        let Some(w) = weak.upgrade() else { return };
        let st = w.global::<ShareState>();
        if st.get_open() || w.global::<InstancesState>().get_import_busy() {
            return;
        }
        reset();
        st.set_name(w.global::<InstancesState>().get_editor_instance_name());
        st.set_error("".into());
        st.set_link("".into());
        st.set_prepared(false);
        st.set_managing(false);
        st.set_busy(false);
        st.set_open(true);
    });
    let weak = ui.as_weak();
    actions.on_close(move || {
        let Some(w) = weak.upgrade() else { return };
        let st = w.global::<ShareState>();
        if st.get_writing() {
            return;
        }
        reset();
        st.set_open(false);
        st.set_files(Default::default());
        st.set_links(Default::default());
        st.set_link("".into());
    });
    let weak = ui.as_weak();
    let dir = data.clone();
    actions.on_prepare(move || {
        let Some(w) = weak.upgrade() else { return };
        let id = w.global::<InstancesState>().get_editor_instance_id();
        run(
            &w,
            dir.clone(),
            Action::Prepare(id.to_string(), catalog.lock().unwrap().clone()),
        );
    });
    let weak = ui.as_weak();
    let dir = data.clone();
    actions.on_publish(move || {
        let Some(w) = weak.upgrade() else { return };
        let Some(draft) = CURRENT.with_borrow(|s| s.draft.clone()) else {
            return;
        };
        run(
            &w,
            dir.clone(),
            Action::Publish(draft, w.global::<ShareState>().get_days() as u32),
        );
    });
    let weak = ui.as_weak();
    let dir = data.clone();
    actions.on_manage(move || {
        if let Some(w) = weak.upgrade() {
            run(&w, dir.clone(), Action::Manage(None));
        }
    });
    let weak = ui.as_weak();
    let dir = data.clone();
    actions.on_revoke(move |link| {
        if let Some(w) = weak.upgrade() {
            run(&w, dir.clone(), Action::Manage(Some(link.to_string())));
        }
    });
    let weak = ui.as_weak();
    actions.on_copy(move |link| {
        if let Some(w) = weak.upgrade() {
            copy(&w, link.to_string(), active_lang(&data));
        }
    });
    #[cfg(any(windows, target_os = "linux"))]
    {
        ui.global::<ShareState>().set_can_register(true);
        let weak = ui.as_weak();
        actions.on_register(move || {
            let weak = weak.clone();
            tokio::task::spawn_blocking(move || {
                let result = register_links();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        match result {
                            Ok(()) => show_toast(&w, "omega:// ✓", false),
                            Err(e) => w.global::<InstancesState>().set_import_error(e.into()),
                        }
                    }
                });
            });
        });
    }
}

#[cfg(target_os = "linux")]
fn register_links() -> Result<(), String> {
    use std::{env, fs, process::Command};
    let mut base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .ok_or("No home directory")?;
    base.push("applications");
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_str().ok_or("Invalid path")?;
    if exe.contains(['"', '\n', '\r', '\\', '$', '%']) || exe.contains(char::from(96)) {
        return Err("Unsupported launcher path".into());
    }
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let entry = format!("[Desktop Entry]\nType=Application\nName=Omega Launcher\nNoDisplay=true\nExec=\"{exe}\" %u\nMimeType=x-scheme-handler/omega;\n");
    let name = "omega-launcher-links.desktop";
    fs::write(base.join(name), entry).map_err(|e| e.to_string())?;
    if !Command::new("xdg-mime")
        .args(["default", name, "x-scheme-handler/omega"])
        .status()
        .map_err(|e| e.to_string())?
        .success()
    {
        return Err("xdg-mime failed".into());
    }
    Ok(())
}

#[cfg(windows)]
fn register_links() -> Result<(), String> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    fn install() -> std::io::Result<()> {
        let exe = std::env::current_exe()?;
        let path = exe.to_str().ok_or(std::io::ErrorKind::InvalidData)?;
        let (protocol, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\Classes\omega")?;
        protocol.set_value("", &"URL:Omega Launcher")?;
        protocol.set_value("URL Protocol", &"")?;
        let (command, _) = protocol.create_subkey(r"shell\open\command")?;
        command.set_value("", &format!(r#""{path}" --import-link "%1""#))
    }

    install().map_err(|e| e.to_string())
}
