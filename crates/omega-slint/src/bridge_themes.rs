use crate::state::{
    active_lang, apply_settings_to_ui, pick_file_native, save_file_native, show_toast,
};
use crate::{MainWindow, SettingsActions, SettingsState};
use omega_core::customization::{
    load_settings, parse_hex_rgb, save_settings, theme_file, LauncherSettings,
    MenusCustomizationState,
};
use omega_core::db::{init_db, kv_get, kv_set};
use omega_core::i18n::tr;
use slint::{Color, ComponentHandle, ModelRc, VecModel};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const PREVIOUS_THEME: &str = "slint_theme_previous_v1";

fn commit_palette(
    data: &Path,
    theme: Option<MenusCustomizationState>,
) -> Result<LauncherSettings, String> {
    let mut conn = init_db(data)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut settings = load_settings(&tx);
    let next = match theme {
        Some(theme) => theme,
        None => {
            let previous = kv_get(&tx, PREVIOUS_THEME)?.ok_or("No previous theme")?;
            theme_file::read(previous.as_bytes())?
        }
    };
    let current = theme_file::encode(&settings.menus_customization)?;
    let current = std::str::from_utf8(&current).map_err(|e| e.to_string())?;
    kv_set(&tx, PREVIOUS_THEME, current)?;
    settings.menus_customization = next;
    save_settings(&tx, &settings)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(settings)
}

fn display_preview(ui: &MainWindow, name: &str, theme: &MenusCustomizationState) {
    let st = ui.global::<SettingsState>();
    let swatches = [
        (&theme.topbar, "#0e121a"),
        (&theme.background, "#06080d"),
        (&theme.catalog, "#0d1117"),
    ]
    .map(|(zone, fallback)| {
        let (r, g, b) = parse_hex_rgb(if zone.enabled { &zone.color } else { fallback });
        Color::from_rgb_u8(r, g, b)
    });
    st.set_theme_preview_colors(ModelRc::new(VecModel::from(swatches.to_vec())));
    st.set_theme_preview_name(name.into());
}

fn persist_palette(ui: &MainWindow, data: PathBuf, draft: Option<MenusCustomizationState>) {
    let st = ui.global::<SettingsState>();
    if st.get_theme_busy() {
        return;
    }
    st.set_theme_busy(true);
    let weak = ui.as_weak();
    tokio::spawn(async move {
        let lang = active_lang(&data);
        let result = tokio::task::spawn_blocking(move || commit_palette(&data, draft)).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            let st = ui.global::<SettingsState>();
            st.set_theme_busy(false);
            if let Ok(Ok(settings)) = result {
                apply_settings_to_ui(&ui, &settings);
                st.set_theme_can_restore(true);
                st.set_theme_preview_name("".into());
            } else {
                show_toast(
                    &ui,
                    tr(
                        lang,
                        "Не вдалося зберегти тему.",
                        "Не удалось сохранить тему.",
                        "Could not save the theme.",
                    ),
                    true,
                );
            }
        });
    });
}

pub fn wire(ui: &MainWindow, data_dir: PathBuf) {
    let draft = Arc::new(Mutex::new(None));
    let acts = ui.global::<SettingsActions>();
    {
        let ui = ui.as_weak();
        let data = data_dir.clone();
        tokio::spawn(async move {
            let saved = tokio::task::spawn_blocking(move || {
                init_db(&data).and_then(|conn| kv_get(&conn, PREVIOUS_THEME))
            })
            .await;
            if matches!(saved, Ok(Ok(Some(_)))) {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.global::<SettingsState>().set_theme_can_restore(true);
                    }
                });
            }
        });
    }
    {
        let ui = ui.as_weak();
        let draft = draft.clone();
        acts.on_preview_theme(move |name| {
            if let (Some(ui), Some(theme)) = (ui.upgrade(), theme_file::preset(&name)) {
                display_preview(&ui, &name, &theme);
                *draft.lock().unwrap() = Some(theme);
            }
        });
    }
    {
        let ui = ui.as_weak();
        let draft = draft.clone();
        acts.on_cancel_theme(move || {
            if let Some(ui) = ui.upgrade() {
                *draft.lock().unwrap() = None;
                ui.global::<SettingsState>()
                    .set_theme_preview_name("".into());
            }
        });
    }
    {
        let ui = ui.as_weak();
        let data = data_dir.clone();
        let draft = draft.clone();
        acts.on_apply_theme(move || {
            if let (Some(ui), Some(theme)) = (ui.upgrade(), draft.lock().unwrap().clone()) {
                persist_palette(&ui, data.clone(), Some(theme));
            }
        });
    }
    {
        let ui = ui.as_weak();
        let data = data_dir.clone();
        acts.on_restore_theme(move || {
            if let Some(ui) = ui.upgrade() {
                persist_palette(&ui, data.clone(), None);
            }
        });
    }
    {
        let ui = ui.as_weak();
        let draft = draft.clone();
        let data = data_dir.clone();
        acts.on_import_theme(move || {
            let Some(ui) = ui.upgrade() else { return };
            let st = ui.global::<SettingsState>();
            if st.get_theme_busy() {
                return;
            }
            let lang = active_lang(&data);
            let title = tr(lang, "Відкрити тему", "Открыть тему", "Open theme");
            let Some(path) = pick_file_native(title, "*.json") else {
                return;
            };
            st.set_theme_busy(true);
            let weak = ui.as_weak();
            let draft = draft.clone();
            tokio::spawn(async move {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(title)
                    .to_owned();
                let result = tokio::task::spawn_blocking(move || {
                    std::fs::File::open(path)
                        .map_err(|e| e.to_string())
                        .and_then(theme_file::read)
                })
                .await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    ui.global::<SettingsState>().set_theme_busy(false);
                    match result {
                        Ok(Ok(theme)) => {
                            display_preview(&ui, &name, &theme);
                            *draft.lock().unwrap() = Some(theme);
                        }
                        _ => show_toast(
                            &ui,
                            tr(
                                lang,
                                "Неприпустимий або завеликий файл теми.",
                                "Некорректный или слишком большой файл темы.",
                                "The theme file is invalid or too large.",
                            ),
                            true,
                        ),
                    }
                });
            });
        });
    }
    {
        let ui = ui.as_weak();
        let data = data_dir;
        acts.on_export_theme(move || {
            let Some(ui) = ui.upgrade() else { return };
            let st = ui.global::<SettingsState>();
            if st.get_theme_busy() {
                return;
            }
            let lang = active_lang(&data);
            let title = tr(lang, "Зберегти тему", "Сохранить тему", "Save theme");
            let Some(path) = save_file_native(title, "omega-theme.json") else {
                return;
            };
            st.set_theme_busy(true);
            let data = data.clone();
            let weak = ui.as_weak();
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    use std::io::Write;
                    let theme = load_settings(&init_db(&data)?).menus_customization;
                    let content = theme_file::encode(&theme)?;
                    let parent = path.parent().ok_or("Invalid theme destination")?;
                    let mut file =
                        tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
                    file.write_all(&content).map_err(|e| e.to_string())?;
                    file.persist(path).map_err(|e| e.to_string())?;
                    Ok::<(), String>(())
                })
                .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.global::<SettingsState>().set_theme_busy(false);
                        if !matches!(result, Ok(Ok(()))) {
                            show_toast(
                                &ui,
                                tr(
                                    lang,
                                    "Не вдалося експортувати тему.",
                                    "Не удалось экспортировать тему.",
                                    "Could not export the theme.",
                                ),
                                true,
                            );
                        }
                    }
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_a_theme_preserves_settings_changed_after_it_was_applied() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let cyber = theme_file::preset("Cyber").unwrap();
        commit_palette(data, Some(cyber)).unwrap();
        let conn = init_db(data).unwrap();
        let mut settings = load_settings(&conn);
        settings.ram_mb = 6144;
        save_settings(&conn, &settings).unwrap();

        let restored = commit_palette(data, None).unwrap();
        assert!(!restored.menus_customization.topbar.enabled);
        assert_eq!(restored.ram_mb, 6144);
        let reapplied = commit_palette(data, None).unwrap();
        assert_eq!(reapplied.menus_customization.topbar.color, "#13515a");
        assert_eq!(reapplied.ram_mb, 6144);
    }
}
