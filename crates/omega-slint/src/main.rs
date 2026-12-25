// Omega Launcher Native Slint Entrypoint — modular 5-layer UI + ultra-low RAM engine.

mod bridge_catalog;
mod bridge_crash;
mod gemini_account;
mod bridge_instances;
mod bridge_share;
mod bridge_transfer;
mod bridge_launch;
mod bridge_settings;
mod bridge_social;
mod bridge_store;
mod catalog_feed;
mod character_3d;
mod state;
mod wallpapers;

mod window_geometry;

use image::RgbaImage;
use slint::ComponentHandle;
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};

slint::include_modules!();

/// Parses optional `--launch <instance_id>` or `--launch=<instance_id>` CLI arguments cleanly.
pub fn parse_launch_arg<I: Iterator<Item = String>>(mut args: I) -> Option<String> {
    let _ = args.next();
    while let Some(arg) = args.next() {
        if arg == "--launch" {
            if let Some(id) = args.next() {
                let clean = id.trim().to_string();
                if !clean.is_empty() {
                    return Some(clean);
                }
            }
        } else if let Some(val) = arg.strip_prefix("--launch=") {
            let clean = val.trim().to_string();
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

/// Forwards one command to the existing launcher window.
fn try_forward_to_running_instance(sock_path: &Path, launch_id: Option<&str>, template: Option<&str>) -> bool {
    match UnixStream::connect(sock_path) {
        Ok(mut stream) => {
            let payload = match (template, launch_id) {
                (Some(link), _) => format!("IMPORT:{link}\n"),
                (None, Some(id)) => format!("LAUNCH:{id}\n"),
                (None, None) => "FOCUS\n".to_string(),
            };
            let _ = stream.write_all(payload.as_bytes());
            let _ = stream.flush();
            true
        }
        Err(_) => {
            if sock_path.exists() {
                let _ = std::fs::remove_file(sock_path);
            }
            false
        }
    }
}

/// Binds the single-instance Unix domain listener socket cleanly.
fn bind_single_instance_listener(sock_path: &Path) -> Option<UnixListener> {
    if let Some(parent) = sock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if sock_path.exists() {
        let _ = std::fs::remove_file(sock_path);
    }
    UnixListener::bind(sock_path).ok()
}

fn open_template_import(ui: &MainWindow, link: String) {
    if !bridge_share::is_link(&link) || ui.global::<ShareState>().get_open() { return; }
    let st = ui.global::<InstancesState>();
    if st.get_create_busy() || st.get_import_busy() || st.get_transfer_review() { return; }
    if st.get_editor_open() { ui.global::<InstancesActions>().invoke_close_editor(); }
    if st.get_create_modal_open() { ui.global::<InstancesActions>().invoke_close_create_modal(); }
    let actions = ui.global::<InstancesActions>();
    actions.invoke_open_import_modal();
    st.set_import_path(link.clone().into());
    actions.invoke_inspect_import_path(link.into());
}

fn seed_defaults_if_empty(data_dir: &std::path::Path) {
    let Ok(conn) = omega_core::db::init_db(data_dir) else {
        return;
    };

    if let Ok(mut insts) = omega_core::db::load_instances(&conn) {
        if insts.is_empty() {
            let def = omega_core::db::DbInstance {
                id: "inst_1".to_string(),
                name: "Vanilla 1.21.4".to_string(),
                mc_version: "1.21.4".to_string(),
                loader: "Fabric".to_string(),
                x: 0.0,
                y: 0.0,
                icon: Some("diamond_sword".to_string()),
                group_name: Some("folder_survival".to_string()),
                play_time_ms: Some(0),
                last_played_at: None,
            };
            let _ = omega_core::db::save_instance(&conn, &def);
            insts.push(def);
        }

        let cur = state::load_or_init_settings(data_dir);
        if !insts.iter().any(|i| i.id == cur.active_instance_id) {
            if let Some(first) = insts.first() {
                state::mutate_and_save_settings(data_dir, None, |cfg| {
                    cfg.active_instance_id = first.id.clone();
                });
            }
        }
    }

    if let Ok(mut accs) = omega_core::db::load_accounts(&conn) {
        if accs.is_empty() {
            let def = omega_core::db::DbAccount {
                name: "ApRoGG".to_string(),
                account_type: "offline".to_string(),
            };
            let _ = omega_core::db::add_account(&conn, &def);
            accs.push(def);
        }

        let cur = state::load_or_init_settings(data_dir);
        if !accs.iter().any(|a| a.name.eq_ignore_ascii_case(&cur.active_account_name)) {
            if let Some(first) = accs.first() {
                state::mutate_and_save_settings(data_dir, None, |cfg| {
                    cfg.active_account_name = first.name.clone();
                });
            }
        }
    }

    if let Ok(servers) = omega_core::db::load_servers(&conn) {
        if servers.is_empty() {
            for (host, name) in [
                ("mc.hypixel.net", "Hypixel Network"),
                ("play.omegamc.net", "Omega Network Lobby"),
                ("127.0.0.1", "Local Server"),
            ] {
                let _ = omega_core::db::save_server(
                    &conn,
                    &omega_core::db::DbServer {
                        host: host.to_string(),
                        port: 25565,
                        name: name.to_string(),
                        favicon: None,
                    },
                );
            }
        }
    }
}

mod memory;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    memory::configure();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(2)
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Let winit select an accelerated renderer and fall back when unavailable.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        std::env::set_var("SLINT_BACKEND", "winit");
    }

    let template_link = std::env::args().skip(1).find(|arg| {
        bridge_share::is_link(arg)
    });
    // A protocol invocation can only open the import preview.
    let launch_target = if template_link.is_some() || std::env::args().nth(1).as_deref() == Some("--import-link") {
        None
    } else {
        parse_launch_arg(std::env::args())
    };
    let data_dir = omega_core::util::app_data_dir();
    let sock_path = data_dir.join("omega-slint.sock");

    // Enforce single-instance window lock and forward `--launch <id>` or focus to existing process
    if try_forward_to_running_instance(&sock_path, launch_target.as_deref(), template_link.as_deref()) {
        return Ok(());
    }
    let single_listener = bind_single_instance_listener(&sock_path);

    seed_defaults_if_empty(&data_dir);
    if let Some(ref target_id) = launch_target {
        if let Ok(conn) = omega_core::db::init_db(&data_dir) {
            if omega_core::db::load_instances(&conn)
                .unwrap_or_default()
                .iter()
                .any(|i| &i.id == target_id)
            {
                state::mutate_and_save_settings(&data_dir, None, |cfg| {
                    cfg.active_instance_id = target_id.clone();
                });
            }
        }
    }

    let ui = MainWindow::new()?;
    let _ = slint::set_xdg_app_id("omega-launcher");
    let settings_init = state::load_or_init_settings(&data_dir);

    let init_skin_bytes = state::active_skin_bytes(&data_dir, &settings_init);
    let default_skin: RgbaImage = image::load_from_memory(&init_skin_bytes)
        .map(|img| img.to_rgba8())
        .unwrap_or_else(|_| RgbaImage::new(64, 64));
    let init_cape = settings_init
        .active_cape_url
        .as_deref()
        .and_then(state::resolve_cape_bytes)
        .and_then(|b| image::load_from_memory(&b).ok().map(|i| i.to_rgba8()));

    let stage_char = Arc::new(StdMutex::new(character_3d::StageCharacter::new(
        default_skin,
        settings_init.active_skin_model == "slim",
        init_cape,
        settings_init.crown_equipped,
    )));

    let social_rt = bridge_social::SocialRuntime::new(data_dir.clone());
    let console = bridge_launch::ConsoleStore::new();

    state::wire_hud(&ui, data_dir.clone(), stage_char.clone());
    state::wire_stage_3d(&ui, data_dir.clone(), stage_char.clone());
    bridge_store::wire_store(&ui, data_dir.clone(), stage_char.clone());
    bridge_instances::wire_instances(&ui, data_dir.clone());
    bridge_transfer::wire(&ui, data_dir.clone());
    bridge_catalog::wire_catalog(&ui, data_dir.clone());
    bridge_social::wire_social(&ui, social_rt.clone(), stage_char);
    bridge_settings::wire_settings(&ui, data_dir.clone());
    bridge_launch::wire_launch_and_console(&ui, data_dir.clone(), social_rt, console);

    // Handle external second-instance messages (shortcut launch or window focus)
    if let Some(listener) = single_listener {
        let ui_ipc = ui.as_weak();
        let dir_ipc = data_dir.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(1)));
                let mut reader = BufReader::new(stream).take(4096);
                if reader.read_line(&mut line).is_ok() && line.ends_with('\n') {
                    let cmd = line.trim().to_string();
                    let ui_w = ui_ipc.clone();
                    let dir_u = dir_ipc.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_w.upgrade() {
                            let _ = window_geometry::show_after_game(&win);
                            if let Some(link) = cmd.strip_prefix("IMPORT:") {
                                open_template_import(&win, link.to_owned());
                            } else if let Some(inst_id) = cmd.strip_prefix("LAUNCH:") {
                                let clean_id = inst_id.trim();
                                if !clean_id.is_empty() {
                                    state::mutate_and_save_settings(&dir_u, None, |cfg| {
                                        cfg.active_instance_id = clean_id.to_string();
                                    });
                                    bridge_instances::refresh_instances_list(&win, &dir_u);
                                }
                                if !win.get_is_game_running()
                                    && !win.global::<HudState>().get_game_launching()
                                {
                                    win.global::<HudActions>().invoke_toggle_play();
                                }
                            }
                        }
                    });
                }
            }
        });
    }

    window_geometry::wire(&ui);
    let geometry = window_geometry::WindowGeometry::load(&data_dir);
    if let Some(geometry) = geometry { geometry.apply(ui.window()); }
    ui.show()?;
    if let Some(geometry) = geometry {
        geometry.restore(ui.window());
    }
    if let Some(link) = template_link {
        open_template_import(&ui, link);
    } else if launch_target.is_some() {
        let ui_start = ui.as_weak();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = ui_start.upgrade() {
                if !win.get_is_game_running() && !win.global::<HudState>().get_game_launching() {
                    win.global::<HudActions>().invoke_toggle_play();
                }
            }
        });
    }

    // Keep the event loop alive while HideToHibernate hides the window; quit explicitly on user close.
    let closing_ui = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = closing_ui.upgrade() {
            window_geometry::WindowGeometry::save(ui.window(), &data_dir);
        }
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });
    let run_res = slint::run_event_loop_until_quit();
    let _ = std::fs::remove_file(&sock_path);
    run_res?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_launch_variants() {
        let a1 = vec!["omega-slint".into(), "--launch".into(), "inst_42".into()];
        assert_eq!(parse_launch_arg(a1.into_iter()), Some("inst_42".to_string()));

        let a2 = vec!["omega-slint".into(), "--launch=pack_7".into()];
        assert_eq!(parse_launch_arg(a2.into_iter()), Some("pack_7".to_string()));

        let a3 = vec!["omega-slint".into()];
        assert_eq!(parse_launch_arg(a3.into_iter()), None);
    }

    #[test]
    fn single_instance_socket_forwards_command() {
        let sock = std::env::temp_dir().join(format!("omega_lock_test_{}.sock", std::process::id()));
        let listener = bind_single_instance_listener(&sock).expect("bind test socket");
        assert!(try_forward_to_running_instance(&sock, Some("inst_99"), None));

        let (stream, _) = listener.accept().expect("accept client");
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "LAUNCH:inst_99");
        drop(listener);
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    #[ignore]
    fn visual_snapshot_verify_ui_states() {
        std::env::set_var("SLINT_BACKEND", "winit-software");
        let ui = MainWindow::new().expect("create MainWindow");
        let out_dir = std::env::temp_dir().join("omega_slint_snapshots");
        let language = std::env::var("OMEGA_SNAPSHOT_LANG").unwrap_or_else(|_| "ru".into());
        state::apply_settings_to_ui(&ui, &omega_core::customization::LauncherSettings {
            lang: language, ..Default::default()
        });
        ui.global::<InstancesState>().on_trim_name(|name| name.trim().into());
        if let Ok(width) = std::env::var("OMEGA_SNAPSHOT_WIDTH") {
            let width = width.parse::<f32>().unwrap();
            ui.window().set_size(slint::LogicalSize::new(width, if width <= 820. { 520. } else { 640. }));
        }
        let _ = std::fs::create_dir_all(&out_dir);

        // Populate mock catalog items so Modrinth view + Loader dropdown renders realistically
        let mock_cards: Vec<CatalogCardEntry> = (0..6)
            .map(|i| CatalogCardEntry {
                id: format!("mod_{i}").into(),
                slug: format!("mod-{i}").into(),
                title: format!("Sodium Optimization #{i}").into(),
                author: "jellysquid3".into(),
                desc: "Modern rendering engine and client-side optimization mod for Minecraft.".into(),
                downloads_formatted: "42.5M".into(),
                source: "Modrinth".into(),
                project_type: "mods".into(),
                loader_1: "fabric".into(),
                loader_2: "neoforge".into(),
                loader_more: "".into(),
                icon_image: Default::default(),
                ambient_backdrop: Default::default(),
                has_icon: false,
                installed: false,
                in_cart: false,
            })
            .collect();
        ui.global::<CatalogState>()
            .set_rows(bridge_catalog::catalog_rows(mock_cards));

        ui.show().expect("show MainWindow");

        let ui_w = ui.as_weak();
        let dir_c = out_dir.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(120), move || {
            if let Some(w) = ui_w.upgrade() {
                let save = |name: &str| {
                    if let Ok(buf) = w.window().take_snapshot() {
                        let img = image::RgbaImage::from_raw(
                            buf.width(),
                            buf.height(),
                            buf.as_bytes().to_vec(),
                        );
                        if let Some(rgba) = img {
                            let _ = rgba.save(dir_c.join(name));
                        }
                    }
                };

                // 1) Modrinth screen + Loader dropdown open (checks opaque non-home backdrop + compact dropdown)
                w.set_active_screen("modrinth".into());
                let catalog_targets = slint::ModelRc::new(slint::VecModel::from(vec![
                    InstanceEntry {
                        id: "survival".into(),
                        name: "Выживание с длинным названием для узкого окна".into(),
                        mc_version: "1.21.4".into(),
                        loader: "Fabric".into(),
                        icon: "diamond_sword".into(),
                        ..Default::default()
                    },
                    InstanceEntry {
                        id: "creative".into(),
                        name: "Творческая сборка".into(),
                        mc_version: "1.20.1".into(),
                        loader: "Forge".into(),
                        icon: "diamond_pickaxe".into(),
                        ..Default::default()
                    },
                ]));
                w.global::<InstancesState>().set_catalog_targets(catalog_targets);
                let hud = w.global::<HudState>();
                hud.set_active_instance_id("survival".into());
                hud.set_active_instance_name("Выживание с длинным названием для узкого окна".into());
                save("verify_catalog_header.png");
                w.global::<CatalogState>().set_target_open(true);
                save("verify_catalog_targets.png");
                w.global::<CatalogState>().set_target_open(false);
                w.global::<CatalogState>().set_loader_dropdown_open(true);
                save("verify_modrinth_dropdown.png");
                w.global::<CatalogState>().set_loader_dropdown_open(false);

                // 2) Instances screen with the folder strip
                w.set_active_screen("instances".into());
                w.global::<InstancesState>()
                    .set_folders(slint::ModelRc::new(slint::VecModel::from(vec![
                        FolderEntry {
                            id: "all".into(),
                            name: "Все сборки".into(),
                            icon: "diamond_sword".into(),
                            ..Default::default()
                        },
                        FolderEntry {
                            id: "survival".into(),
                            name: "Выживание".into(),
                            icon: "diamond_pickaxe".into(),
                            ..Default::default()
                        },
                    ])));
                let instances = w.global::<InstancesState>();
                instances.set_instances(slint::ModelRc::new(slint::VecModel::from(vec![
                    InstanceEntry { id: "source".into(), name: "Выживание".into(),
                        mc_version: "1.21.4".into(), loader: "Fabric".into(),
                        icon: "diamond_sword".into(), ..Default::default() }
                ])));
                save("verify_instances_folders.png");
                instances.set_folder_labels(slint::ModelRc::new(slint::VecModel::from(vec!["Без папки".into(), "Выживание".into()])));
                instances.set_create_modal_open(true);
                instances.set_transfer_source("source".into());
                instances.set_transfer_name("Выживание".into());
                instances.set_transfer_from("1.21.4".into());
                instances.set_create_version("1.20.1".into());
                instances.set_version_loading(false);
                instances.set_version_fallback(false);
                instances.set_visible_versions(slint::ModelRc::new(slint::VecModel::from(vec![
                    VersionCatalogEntry {id:"1.20.1".into(),vtype:"release".into(),..Default::default()}
                ])));
                instances.set_total_filtered_versions(1);
                save("verify_transfer_form.png");
                instances.set_transfer_source("".into());
                instances.set_create_name(" Выживание с длинным названием для проверки переноса имени и переключения единиц ".into());
                instances.set_create_ram_mb(3500);
                instances.set_create_ram_gb(false);
                bridge_instances::format_ram(&instances);
                save("verify_create.png");
                instances.set_create_ram_invalid(true);
                instances.set_create_ram_input("511".into());
                save("verify_create_invalid.png");
                instances.set_create_ram_invalid(false);
                instances.set_transfer_source("source".into());
                instances.set_create_name("".into());
                instances.set_transfer_ready(true);
                instances.set_transfer_from("26.4".into());
                instances.set_create_version("26.4.1".into());
                instances.set_transfer_count(2);
                instances.set_transfer_total(3);
                instances.set_transfer_platform("Fabric".into());
                instances.set_jar_preview_available(true);
                instances.set_transfer_size("Скачать 2.6 MB · На диске 2.6 MB".into());
                let rows = std::rc::Rc::new(slint::VecModel::from(vec![
                    TransferRow { path: "fabric-api 0.170.0 26.4.1".into(), kind: "Mod".into(), description: "Скачать · 1.8 MB".into(), ..Default::default() },
                    TransferRow { index: 1, path: "clay-soldiers 1.6.4 26.4.1".into(), kind: "Mod".into(), description: "Скачать · 786.3 KB".into(), ..Default::default() },
                    TransferRow { index: 2, kind: "Ресурспак".into(), path: "Мои текстуры для выживания с очень длинным названием для проверки ширины карточки".into(), description: "Исключено".into(), skipped: true, excluded: true, ..Default::default() }
                ]));
                instances.set_transfer_rows(rows.clone().into());
                instances.set_transfer_review(true);
                instances.set_original_count(3);
                save("verify_transfer_review.png");
                if w.window().size().width == 820 && w.window().scale_factor() == 1.0 {
                    use slint::platform::{PointerEventButton,WindowEvent};
                    let clicked = std::rc::Rc::new(std::cell::Cell::new(-1));
                    let captured=clicked.clone();
                    w.global::<InstancesActions>().on_transfer_toggle(move |i| captured.set(i));
                    let position = slint::LogicalPosition::new(81.,244.);
                    let button = PointerEventButton::Left;
                    w.window().dispatch_event(WindowEvent::PointerPressed{position,button});
                    w.window().dispatch_event(WindowEvent::PointerReleased{position,button});
                    assert_eq!(clicked.get(),0);
                }
                instances.set_release_index(0);
                instances.set_release_project("mr:P7dR8mSH".into());
                instances.set_release_info("fabric-api 0.170.0 26.4.1".into());
                instances.set_beta_releases(true);
                instances.set_release_options(slint::ModelRc::new(slint::VecModel::from(vec![
                    "release · fabric-api 0.170.0 26.4.1 · 1.8 MB".into(),
                    "beta · fabric-api 0.171.0 26.4.1 · 1.8 MB".into(),
                ])));
                save("verify_transfer_choices.png");
                instances.set_release_index(-1);
                instances.set_transfer_review(false);
                instances.set_create_modal_open(false);
                let share = w.global::<ShareState>();
                share.set_open(true);
                share.set_name("Выживание".into());
                share.set_prepared(true);
                share.set_files(slint::ModelRc::new(slint::VecModel::from(vec![
                    "+ mods/sodium.jar · mr:AANobbMI".into(),
                    "– resourcepacks/Local.zip".into(),
                ])));
                save("verify_share.png");
                share.set_open(false);

                // 3) Catalog installation queue with a fallback thumbnail
                w.set_active_screen("modrinth".into());
                let catalog = w.global::<CatalogState>();
                catalog.set_cart(slint::ModelRc::new(slint::VecModel::from(vec![
                    CartItemEntry {
                        instance_id: "survival".into(),
                        instance_name: "Выживание".into(),
                        mc_version: "1.21.4".into(),
                        loader: "Fabric".into(),
                        id: "mod_0".into(),
                        title: "Sodium Optimization".into(),
                        project_type: "mods".into(),
                        checked: true,
                        status: "pending".into(),
                        ..Default::default()
                    },
                ])));
                save("verify_modrinth_queue_button.png");
                catalog.set_cart_open(true);
                save("verify_modrinth_queue.png");
                catalog.set_cart_open(false);

                // 4) Store search bar below the tabs
                w.set_active_screen("store".into());
                save("verify_store_search.png");
                let store = w.global::<StoreState>();
                store.set_skins_first_page(2);
                store.set_skins_last_page(3);
                store.set_skins_first_page_size(5);
                store.set_inside_skins(slint::ModelRc::new(slint::VecModel::from(
                    (1..=8).map(|index| InsideSkinEntry {
                        nickname: format!("Skin_{index}").into(),
                        ..Default::default()
                    }).collect::<Vec<_>>(),
                )));
                save("verify_store_first_page.png");
                let page_request = std::rc::Rc::new(std::cell::Cell::new(0));
                let forward = page_request.clone();
                w.global::<StoreActions>().on_load_more_skins(move || forward.set(1));
                let backward = page_request.clone();
                w.global::<StoreActions>().on_load_previous_skins(move || backward.set(-1));
                for (delta_y, expected) in [(-1300.0, 1), (1300.0, -1)] {
                    w.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                        position: slint::LogicalPosition::new(360.0, 265.0),
                        delta_x: 0.0,
                        delta_y,
                    });
                    assert_eq!(page_request.get(), expected);
                    if expected == 1 { save("verify_store_second_page.png"); }
                }

                w.set_active_screen("settings".into());
                let settings = w.global::<SettingsState>();
                settings.set_active_tab("appearance".into());
                settings.set_appearance_subtab("topbar".into());
                settings.set_topbar_items(slint::ModelRc::new(slint::VecModel::from(vec![
                    LayoutItemRow { id: "play".into(), label: "Play".into() },
                    LayoutItemRow { id: "settings".into(), label: "Settings".into() },
                ])));
                save("verify_topbar_editor.png");
                if w.window().size().width == 820 && w.window().scale_factor() == 1.0 {
                    use slint::platform::{PointerEventButton, WindowEvent};
                    let moved = std::rc::Rc::new(std::cell::Cell::new(None));
                    let captured = moved.clone();
                    w.global::<SettingsActions>().on_move_topbar_item(move |from, offset| {
                        captured.set(Some((from, offset)));
                    });
                    let start = slint::LogicalPosition::new(297.0, 215.0);
                    let end = slint::LogicalPosition::new(341.0, 215.0);
                    let button = PointerEventButton::Left;
                    w.window().dispatch_event(WindowEvent::PointerPressed { position: start, button });
                    w.window().dispatch_event(WindowEvent::PointerMoved { position: end });
                    w.window().dispatch_event(WindowEvent::PointerReleased { position: end, button });
                    assert_eq!(moved.get(), Some((0, 1)));
                }

                w.set_active_screen("console".into());
                let console = w.global::<ConsoleState>();
                console.set_crash_title("Instance crashed · Minecraft 26.4 (Fabric)".into());
                console.set_crash_diagnosis("Clay Soldiers Remoulded 1.6.3 requires Fabric API. The dependency is missing.".into());
                console.set_crash_evidence("Mod 'Clay Soldiers Remoulded' (claysoldiers) 1.6.3 requires any version of fabric-api, which is missing!".into());
                console.set_crash_repair("Install compatible Fabric API".into());
                console.set_visible_lines(slint::ModelRc::new(slint::VecModel::from(
                    (1..=1500).map(|line_num| ConsoleLogLine {
                        line_num,
                        level: "ERROR".into(),
                        channel: "GAME".into(),
                        message: format!("Log line {line_num}").into(),
                    }).collect::<Vec<_>>(),
                )));
                save("verify_crash_collapsed.png");
                console.set_evidence_open(true);
                save("verify_crash_expanded.png");
                #[cfg(target_os = "linux")]
                let memory_sample = |phase: &str| {
                    if let Ok(stats) = std::fs::read_to_string("/proc/self/smaps_rollup") {
                        for line in stats.lines().filter(|line| line.starts_with("Rss:") || line.starts_with("Pss:")) {
                            println!("console {phase} {line}");
                        }
                    }
                };
                #[cfg(target_os = "linux")]
                memory_sample("before_scroll");
                for cycle in 1..=10 {
                    for delta_y in [-900.0, 900.0] {
                        w.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                            position: slint::LogicalPosition::new(380.0, 455.0),
                            delta_x: 0.0,
                            delta_y,
                        });
                        let image = w.window().take_snapshot().expect("render scrolled journal");
                        assert!(image.width() > 0);
                    }
                    #[cfg(target_os = "linux")]
                    if cycle == 3 || cycle == 10 {
                        memory_sample(cycle.to_string().as_str());
                    }
                    #[cfg(not(target_os = "linux"))]
                    let _ = cycle;
                }


                // 3) Home screen + Account dropdown open
                w.set_active_screen("home".into());
                w.global::<HudState>().set_account_dropdown_open(true);
                save("verify_account_dropdown.png");
                w.global::<HudState>().set_account_dropdown_open(false);

                // 4) Home screen + GitHub tooltip hover
                w.window().dispatch_event(slint::platform::WindowEvent::PointerMoved {
                    position: slint::LogicalPosition::new(37.0, 37.0),
                });
                let w2 = w.as_weak();
                let dir2 = dir_c.clone();
                slint::Timer::single_shot(std::time::Duration::from_millis(160), move || {
                    if let Some(w_inner) = w2.upgrade() {
                        if let Ok(buf) = w_inner.window().take_snapshot() {
                            if let Some(rgba) = image::RgbaImage::from_raw(
                                buf.width(),
                                buf.height(),
                                buf.as_bytes().to_vec(),
                            ) {
                                let _ = rgba.save(dir2.join("verify_tooltip_github.png"));
                            }
                        }
                        // 5) Hover TopBar nav button ("Servers" around x=528, y=37)
                        w_inner.window().dispatch_event(
                            slint::platform::WindowEvent::PointerMoved {
                                position: slint::LogicalPosition::new(528.0, 37.0),
                            },
                        );
                        let w3 = w_inner.as_weak();
                        let dir3 = dir2.clone();
                        slint::Timer::single_shot(std::time::Duration::from_millis(160), move || {
                            if let Some(w_last) = w3.upgrade() {
                                if let Ok(buf) = w_last.window().take_snapshot() {
                                    if let Some(rgba) = image::RgbaImage::from_raw(
                                        buf.width(),
                                        buf.height(),
                                        buf.as_bytes().to_vec(),
                                    ) {
                                        let _ = rgba.save(dir3.join("verify_tooltip_topbar.png"));
                                    }
                                }
                            }
                            let _ = slint::quit_event_loop();
                        });
                    } else {
                        let _ = slint::quit_event_loop();
                    }
                });
                return;
            }
            let _ = slint::quit_event_loop();
        });
        let _ = slint::run_event_loop_until_quit();
    }
}
