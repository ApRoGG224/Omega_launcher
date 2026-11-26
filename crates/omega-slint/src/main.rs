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
use std::sync::{Arc, Mutex as StdMutex};

slint::include_modules!();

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
                ("127.0.0.1", "Локальный сервер"),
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

    let data_dir = omega_core::util::app_data_dir();
    seed_defaults_if_empty(&data_dir);

    let ui = MainWindow::new()?;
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
    bridge_store::wire_store(&ui, data_dir.clone(), stage_char);
    bridge_instances::wire_instances(&ui, data_dir.clone());
    bridge_catalog::wire_catalog(&ui, data_dir.clone());
    bridge_social::wire_social(&ui, social_rt.clone());
    bridge_settings::wire_settings(&ui, data_dir.clone());
    bridge_launch::wire_launch_and_console(&ui, data_dir, social_rt, console);

    ui.show()?;
    ui.run()?;
    Ok(())
}
