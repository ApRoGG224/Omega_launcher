// Omega Launcher Native Slint Entrypoint — modular 5-layer UI + ultra-low RAM engine.

mod bridge_catalog;
mod bridge_instances;
mod bridge_launch;
mod bridge_settings;
mod bridge_social;
mod bridge_store;
mod character_3d;
mod state;

use image::RgbaImage;
use slint::ComponentHandle;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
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

/// Attempts to connect to an already-running instance's Unix socket and forward a `LAUNCH` or `FOCUS` command.
fn try_forward_to_running_instance(sock_path: &Path, launch_id: Option<&str>) -> bool {
    match UnixStream::connect(sock_path) {
        Ok(mut stream) => {
            let payload = match launch_id {
                Some(id) => format!("LAUNCH:{id}\n"),
                None => "FOCUS\n".to_string(),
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

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Default to Slint Software Renderer so GPU driver VRAM overhead stays near zero.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        std::env::set_var("SLINT_BACKEND", "winit-software");
    }

    let launch_target = parse_launch_arg(std::env::args());
    let data_dir = omega_core::util::app_data_dir();
    let sock_path = data_dir.join("omega-slint.sock");

    // Enforce single-instance window lock and forward `--launch <id>` or focus to existing process
    if try_forward_to_running_instance(&sock_path, launch_target.as_deref()) {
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

    let init_skin_bytes = state::resolve_skin_bytes(
        if settings_init.active_skin_url.is_empty() {
            &settings_init.active_skin_name
        } else {
            &settings_init.active_skin_url
        },
    );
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
                let mut reader = BufReader::new(stream);
                if reader.read_line(&mut line).is_ok() {
                    let cmd = line.trim().to_string();
                    let ui_w = ui_ipc.clone();
                    let dir_u = dir_ipc.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_w.upgrade() {
                            let _ = win.window().show();
                            if let Some(inst_id) = cmd.strip_prefix("LAUNCH:") {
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

    ui.show()?;
    if launch_target.is_some() {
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
    ui.window().on_close_requested(|| {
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
        assert!(try_forward_to_running_instance(&sock, Some("inst_99")));

        let (stream, _) = listener.accept().expect("accept client");
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "LAUNCH:inst_99");
        drop(listener);
        let _ = std::fs::remove_file(&sock);
    }
}
