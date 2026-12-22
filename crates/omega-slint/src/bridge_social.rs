// Async Social, Accounts, Device Code Auth, Servers Ping/MOTD, & Supabase Realtime Friends Bridge.

use futures_util::stream::{self, StreamExt};
use omega_core::db::DbServer;
use omega_core::i18n::{tr, Lang};
use omega_core::network::{parse_minecraft_motd_spans, ping_server};
use omega_core::supabase::{
    DirectChatMessage, FriendDirection, FriendsData, InviteInfo, OmegaProfile, PresenceState,
    RealtimeCommand, RealtimeEvent, SupabaseClient, SupabaseConfig, SupabaseSession,
};
use slint::{Color, ComponentHandle, Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::mpsc;

use crate::character_3d::StageCharacter;
use crate::state::{
    active_lang, copy_to_clipboard, decode_base64_or_data_url_image, extract_skin_head_avatar,
    is_valid_mc_nickname, load_or_init_settings, mutate_and_save_settings, resolve_skin_bytes,
    show_toast, sync_hud_accounts_and_shortcuts, sync_stage_skin,
};
use crate::{
    AccountsActions, ChatMessageRow, FriendRequestRow, FriendRow, FriendsActions, FriendsState,
    HudActions, HudState, I18n, MainWindow, ModalActions, ModalState, MotdSpanEntry, SearchUserRow,
    ServerEntry, ServersActions, ServersState,
};

pub struct SocialRuntime {
    pub data_dir: PathBuf,
    pub supabase_cfg: Option<SupabaseConfig>,
    pub session: StdMutex<Option<SupabaseSession>>,
    pub profile: StdMutex<Option<OmegaProfile>>,
    pub friends_data: StdMutex<FriendsData>,
    pub presences: StdMutex<HashMap<String, PresenceState>>,
    pub dm_history: StdMutex<HashMap<String, Vec<ChatMessageRow>>>,
    pub realtime_tx: StdMutex<Option<mpsc::UnboundedSender<RealtimeCommand>>>,
    pub ms_cancel: AtomicBool,
    pub pending_quick_play: StdMutex<Option<String>>,
}

impl SocialRuntime {
    pub fn new(data_dir: PathBuf) -> Arc<Self> {
        let cfg = SupabaseConfig::load(Some(&PathBuf::from(".")));
        Arc::new(Self {
            data_dir,
            supabase_cfg: cfg,
            session: StdMutex::new(None),
            profile: StdMutex::new(None),
            friends_data: StdMutex::new(FriendsData::default()),
            presences: StdMutex::new(HashMap::new()),
            dm_history: StdMutex::new(HashMap::new()),
            realtime_tx: StdMutex::new(None),
            ms_cancel: AtomicBool::new(false),
            pending_quick_play: StdMutex::new(None),
        })
    }

    pub fn set_presence(&self, status: &str, inst_name: Option<String>, server_host: Option<String>) {
        if let Some(tx) = self.realtime_tx.lock().unwrap().as_ref() {
            let _ = tx.send(RealtimeCommand::TrackStatus(PresenceState {
                status: status.to_string(),
                instance_name: inst_name,
                server_host,
            }));
        }
    }
}

fn rebuild_friends_ui(ui: &MainWindow, rt: &Arc<SocialRuntime>) {
    let fdata = rt.friends_data.lock().unwrap().clone();
    let pres = rt.presences.lock().unwrap().clone();

    let mut online_cnt = 0i32;
    let friend_rows: Vec<FriendRow> = fdata
        .friends
        .iter()
        .map(|f| {
            let p = pres.get(&f.id);
            let status_s = match p {
                Some(st) if st.status == "in_game" => {
                    online_cnt += 1;
                    "in_game"
                }
                Some(_) => {
                    online_cnt += 1;
                    "online"
                }
                None => "offline",
            };
            let head = extract_skin_head_avatar(&resolve_skin_bytes(&f.username)).unwrap_or_default();
            FriendRow {
                friendship_id: f.id.clone().into(),
                user_id: f.id.clone().into(),
                username: f.username.clone().into(),
                friend_code: f.friend_code.clone().into(),
                status: status_s.into(),
                mc_version: p
                    .and_then(|s| s.instance_name.clone())
                    .unwrap_or_default()
                    .into(),
                server_ip: p
                    .and_then(|s| s.server_host.clone())
                    .unwrap_or_default()
                    .into(),
                avatar_image: head,
            }
        })
        .collect();

    let req_rows: Vec<FriendRequestRow> = fdata
        .requests
        .iter()
        .map(|r| FriendRequestRow {
            friendship_id: r.id.clone().into(),
            username: r.username.clone().into(),
            friend_code: r.friend_code.clone().into(),
            incoming: r.direction == FriendDirection::Incoming,
        })
        .collect();

    ui.global::<HudState>().set_friends_online_count(online_cnt);
    let fs = ui.global::<FriendsState>();
    fs.set_friends(ModelRc::new(VecModel::from(friend_rows)));
    fs.set_requests(ModelRc::new(VecModel::from(req_rows)));
}

fn start_supabase_session(
    ui_weak: slint::Weak<MainWindow>,
    rt: Arc<SocialRuntime>,
    cfg: SupabaseConfig,
    session: SupabaseSession,
    profile: Option<OmegaProfile>,
) {
    *rt.session.lock().unwrap() = Some(session.clone());
    *rt.profile.lock().unwrap() = profile.clone();
    if let Ok(conn) = omega_core::db::init_db(&rt.data_dir) {
        let _ = SupabaseClient::save_session(&conn, Some(&session));
        if let Some(ref p) = profile {
            if let Ok(raw) = serde_json::to_string(p) {
                let _ = omega_core::db::kv_set(&conn, "supabase_profile_v1", &raw);
            }
        }
    }

    let ui_hud = ui_weak.clone();
    let prof_for_ui = profile.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(w) = ui_hud.upgrade() {
            let hud = w.global::<HudState>();
            hud.set_omega_logged_in(true);
            if let Some(p) = prof_for_ui {
                hud.set_omega_username(p.username.into());
                hud.set_omega_friend_code(p.friend_code.into());
            }
        }
    });

    // Spawn Phoenix Realtime WebSocket loop
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RealtimeEvent>();
    let client = SupabaseClient::new(cfg);
    let cmd_tx = client.spawn_realtime(session.clone(), ev_tx);
    *rt.realtime_tx.lock().unwrap() = Some(cmd_tx);

    // Load initial friends & requests
    let rt_load = rt.clone();
    let ui_load = ui_weak.clone();
    let sess_load = session.clone();
    tokio::spawn(async move {
        if let Ok(fdata) = client.load_friends(&sess_load).await {
            *rt_load.friends_data.lock().unwrap() = fdata;
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui_load.upgrade() {
                    rebuild_friends_ui(&w, &rt_load);
                }
            });
        }
    });

    // Listen for live Realtime events
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            match ev {
                RealtimeEvent::Connected => {
                    rt.set_presence("online", None, None);
                    let ui_c = ui_weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_c.upgrade() {
                            w.global::<FriendsState>().set_realtime_connected(true);
                        }
                    });
                }
                RealtimeEvent::Disconnected(_) => {
                    let ui_c = ui_weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_c.upgrade() {
                            w.global::<FriendsState>().set_realtime_connected(false);
                        }
                    });
                }
                RealtimeEvent::PresenceSync(map) => {
                    *rt.presences.lock().unwrap() = map;
                    let ui_c = ui_weak.clone();
                    let rt_c = rt.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_c.upgrade() {
                            rebuild_friends_ui(&w, &rt_c);
                        }
                    });
                }
                RealtimeEvent::Invite(inv) => {
                    let ui_c = ui_weak.clone();
                    let lang = active_lang(&rt.data_dir);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_c.upgrade() {
                            let fs = w.global::<FriendsState>();
                            fs.set_invite_from_name(inv.from_name.clone().into());
                            fs.set_invite_server_ip(inv.host_port.clone().into());
                            fs.set_invite_mc_version("Quick Play".into());
                            fs.set_invite_visible(true);
                            let verb = tr(lang, "запрошує на сервер", "приглашает на сервер", "invites you to");
                            show_toast(
                                &w,
                                format!("{} {verb} {}", inv.from_name, inv.host_port),
                                false,
                            );
                        }
                    });
                }
                RealtimeEvent::DirectMessage(dm) => {
                    let lang = active_lang(&rt.data_dir);
                    let row = ChatMessageRow {
                        from_me: false,
                        sender_name: dm.from_name.clone().into(),
                        text: dm.text.clone().into(),
                        time: tr(lang, "щойно", "сейчас", "now").into(),
                    };
                    let mut hist = rt.dm_history.lock().unwrap();
                    hist.entry(dm.from_id.clone()).or_default().push(row);
                    let active_thread = hist.get(&dm.from_id).cloned().unwrap_or_default();
                    drop(hist);
                    let from_id = dm.from_id.clone();
                    let ui_c = ui_weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_c.upgrade() {
                            let fs = w.global::<FriendsState>();
                            if fs.get_active_chat_user_id() == from_id {
                                fs.set_chat_messages(ModelRc::new(VecModel::from(active_thread)));
                            }
                            let msg = match lang {
                                Lang::Uk => format!("Повідомлення від {}", dm.from_name),
                                Lang::En => format!("Message from {}", dm.from_name),
                                Lang::Ru => format!("Сообщение от {}", dm.from_name),
                            };
                            show_toast(&w, msg, false);
                        }
                    });
                }
            }
        }
    });
}

fn trigger_microsoft_device_flow(ui: &MainWindow, rt: Arc<SocialRuntime>, stage: Arc<StdMutex<StageCharacter>>) {
    let lang = active_lang(&rt.data_dir);
    rt.ms_cancel.store(false, Ordering::SeqCst);
    ui.global::<HudState>().set_ms_auth_busy(true);
    let ms = ui.global::<ModalState>();
    ms.set_device_user_code("...".into());
    ms.set_device_status(
        tr(
            lang,
            "Отримання одноразового коду Microsoft...",
            "Получение одноразового кода Microsoft...",
            "Requesting Microsoft device code...",
        )
        .into(),
    );
    ms.set_device_modal_open(true);

    let ui_weak = ui.as_weak();
    let rt_c = rt;
    tokio::spawn(async move {
        match omega_core::auth::initiate_device_code().await {
            Ok(resp) => {
                let code = resp.user_code.clone();
                let url = resp.verification_uri.clone();
                let dev_code = resp.device_code.clone();
                let interval = std::time::Duration::from_secs(resp.interval.max(4));
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_secs(resp.expires_in.min(900));

                let ui_c = ui_weak.clone();
                let code_ui = code.clone();
                let url_ui = url.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_c.upgrade() {
                        let ms = w.global::<ModalState>();
                        ms.set_device_user_code(code_ui.into());
                        ms.set_device_verify_url(url_ui.into());
                        ms.set_device_status(
                            tr(
                                lang,
                                "Очікування підтвердження у браузері...",
                                "Ожидание подтверждения в браузере...",
                                "Waiting for browser confirmation...",
                            )
                            .into(),
                        );
                    }
                });

                while std::time::Instant::now() < deadline {
                    if rt_c.ms_cancel.load(Ordering::SeqCst) {
                        return;
                    }
                    tokio::time::sleep(interval).await;
                    if rt_c.ms_cancel.load(Ordering::SeqCst) {
                        return;
                    }
                    match omega_core::auth::poll_device_code(&dev_code).await {
                        Ok(Some((ms_tok, ref_tok, expires_in))) => {
                            match omega_core::auth::complete_minecraft_auth_with_log(&ms_tok, None)
                                .await
                            {
                                Ok(prof) => {
                                    let now_secs = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .unwrap_or_default()
                                        .as_secs();
                                    let auth_json = serde_json::json!({
                                        "name": prof.name,
                                        "uuid": prof.uuid,
                                        "access_token": prof.access_token,
                                        "refresh_token": ref_tok,
                                        "auth_flow": "device_code",
                                        "expires_at": now_secs + expires_in,
                                    });
                                    let _ = omega_core::auth::write_cached_auth(
                                        &rt_c.data_dir,
                                        &auth_json,
                                    );
                                    if let Ok(conn) = omega_core::db::init_db(&rt_c.data_dir) {
                                        let _ = omega_core::db::add_account(
                                            &conn,
                                            &omega_core::db::DbAccount {
                                                name: prof.name.clone(),
                                                account_type: "microsoft".to_string(),
                                            },
                                        );
                                    }
                                    let s = mutate_and_save_settings(&rt_c.data_dir, None, |cfg| {
                                        cfg.select_skin_account(&prof.name);
                                    });
                                    let ui_ok = ui_weak.clone();
                                    let dir_ok = rt_c.data_dir.clone();
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(w) = ui_ok.upgrade() {
                                            w.global::<HudState>().set_ms_auth_busy(false);
                                            w.global::<ModalState>().set_device_modal_open(false);
                                            sync_stage_skin(&stage, &dir_ok, &s);
                                            sync_hud_accounts_and_shortcuts(
                                                &w,
                                                &dir_ok,
                                                &s.active_instance_id,
                                                &s.active_account_name,
                                            );
                                            let msg = match active_lang(&dir_ok) {
                                                Lang::Uk => format!("Microsoft вхід виконано: {}", s.active_account_name),
                                                Lang::En => format!("Microsoft signed in: {}", s.active_account_name),
                                                Lang::Ru => format!("Microsoft вход выполнен: {}", s.active_account_name),
                                            };
                                            show_toast(&w, msg, false);
                                        }
                                    });
                                }
                                Err(e) => {
                                    let ui_e = ui_weak.clone();
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(w) = ui_e.upgrade() {
                                            w.global::<HudState>().set_ms_auth_busy(false);
                                            w.global::<ModalState>().set_device_modal_open(false);
                                            show_toast(&w, format!("MS Auth: {e}"), true);
                                        }
                                    });
                                }
                            }
                            return;
                        }
                        Ok(None) => continue,
                        Err(e) => {
                            let ui_e = ui_weak.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = ui_e.upgrade() {
                                    w.global::<HudState>().set_ms_auth_busy(false);
                                    w.global::<ModalState>().set_device_modal_open(false);
                                    show_toast(&w, format!("Device Flow: {e}"), true);
                                }
                            });
                            return;
                        }
                    }
                }
            }
            Err(e) => {
                let ui_e = ui_weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_e.upgrade() {
                        w.global::<HudState>().set_ms_auth_busy(false);
                        w.global::<ModalState>().set_device_modal_open(false);
                        show_toast(&w, format!("MS Device Code Error: {e}"), true);
                    }
                });
            }
        }
    });
}

pub fn refresh_and_ping_servers(ui: &MainWindow, data_dir: PathBuf) {
    let settings = load_or_init_settings(&data_dir);
    let inst_servers =
        omega_core::servers::list_instance_servers(&data_dir, &settings.active_instance_id)
            .unwrap_or_default();
    let db_servers = omega_core::db::init_db(&data_dir)
        .ok()
        .and_then(|c| omega_core::db::load_servers(&c).ok())
        .unwrap_or_default();

    struct RawSrv {
        name: String,
        host_display: String,
        host: String,
        port: u16,
        source: String,
        initial_fav: Option<String>,
    }

    let mut list: Vec<RawSrv> = Vec::new();
    for s in inst_servers {
        let (h, p) = omega_core::launch::parse_server_address(&s.ip)
            .unwrap_or_else(|| (s.ip.clone(), 25565));
        list.push(RawSrv {
            name: if s.name.is_empty() { s.ip.clone() } else { s.name },
            host_display: s.ip,
            host: h,
            port: p,
            source: "instance".to_string(),
            initial_fav: s.icon,
        });
    }
    for s in db_servers {
        let disp = if s.port == 25565 {
            s.host.clone()
        } else {
            format!("{}:{}", s.host, s.port)
        };
        if !list.iter().any(|x| x.host_display.eq_ignore_ascii_case(&disp)) {
            list.push(RawSrv {
                name: s.name,
                host_display: disp,
                host: s.host,
                port: s.port,
                source: "saved".to_string(),
                initial_fav: s.favicon,
            });
        }
    }

    let lang = active_lang(&data_dir);
    let ping_pending_txt = tr(lang, "Перевірка статусу...", "Проверка статуса...", "Checking status...");
    let offline_err_txt = tr(lang, "Сервер недоступний", "Сервер недоступен", "Server unreachable");
    let initial_ui: Vec<ServerEntry> = list
        .iter()
        .map(|s| {
            let fav = s.initial_fav.as_deref().and_then(decode_base64_or_data_url_image);
            ServerEntry {
                name: s.name.clone().into(),
                host: s.host_display.clone().into(),
                source: s.source.clone().into(),
                online: false,
                pinging: true,
                ping_ms: 0,
                players_online: 0,
                players_max: 0,
                version_name: "".into(),
                has_favicon: fav.is_some(),
                favicon: fav.unwrap_or_default(),
                motd_spans: ModelRc::new(VecModel::from(vec![MotdSpanEntry {
                    text: ping_pending_txt.into(),
                    text_color: Color::from_rgb_u8(148, 163, 184),
                    bold: false,
                    italic: false,
                }])),
            }
        })
        .collect();

    let ss = ui.global::<ServersState>();
    ss.set_refreshing(true);
    ss.set_servers(ModelRc::new(VecModel::from(initial_ui)));

    let ui_weak = ui.as_weak();
    tokio::spawn(async move {
        let pinged = stream::iter(list.into_iter().map(|s| async move {
            let res = ping_server(s.host.clone(), Some(s.port)).await;
            (s, res)
        }))
        .buffered(6)
        .collect::<Vec<_>>()
        .await;

        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = ui_weak.upgrade() {
                let rows: Vec<ServerEntry> = pinged
                    .into_iter()
                    .map(|(s, res)| match res {
                        Ok(info) if info.online => {
                            let fav = info
                                .favicon
                                .as_deref()
                                .or(s.initial_fav.as_deref())
                                .and_then(decode_base64_or_data_url_image);
                            let spans: Vec<MotdSpanEntry> = parse_minecraft_motd_spans(&info.motd)
                                .into_iter()
                                .take(24)
                                .map(|sp| MotdSpanEntry {
                                    text: sp.text.into(),
                                    text_color: Color::from_rgb_u8(
                                        sp.color_rgb.0,
                                        sp.color_rgb.1,
                                        sp.color_rgb.2,
                                    ),
                                    bold: sp.bold,
                                    italic: sp.italic,
                                })
                                .collect();
                            ServerEntry {
                                name: s.name.into(),
                                host: s.host_display.into(),
                                source: s.source.into(),
                                online: true,
                                pinging: false,
                                ping_ms: info.latency_ms as i32,
                                players_online: info.players_online,
                                players_max: info.players_max,
                                version_name: info.version.unwrap_or_default().into(),
                                has_favicon: fav.is_some(),
                                favicon: fav.unwrap_or_default(),
                                motd_spans: ModelRc::new(VecModel::from(spans)),
                            }
                        }
                        _ => ServerEntry {
                            name: s.name.into(),
                            host: s.host_display.into(),
                            source: s.source.into(),
                            online: false,
                            pinging: false,
                            ping_ms: 0,
                            players_online: 0,
                            players_max: 0,
                            version_name: "".into(),
                            has_favicon: false,
                            favicon: Default::default(),
                            motd_spans: ModelRc::new(VecModel::from(vec![MotdSpanEntry {
                                text: offline_err_txt.into(),
                                text_color: Color::from_rgb_u8(248, 113, 113),
                                bold: false,
                                italic: false,
                            }])),
                        },
                    })
                    .collect();

                let ss = w.global::<ServersState>();
                ss.set_refreshing(false);
                ss.set_servers(ModelRc::new(VecModel::from(rows)));
            }
        });
    });
}

pub fn wire_social(
    ui: &MainWindow,
    rt: Arc<SocialRuntime>,
    stage: Arc<StdMutex<StageCharacter>>,
) {
    // Auto-restore cached Supabase Omega session cleanly on startup
    if let Some(cfg) = rt.supabase_cfg.clone() {
        let client = SupabaseClient::new(cfg.clone());
        let saved = omega_core::db::init_db(&rt.data_dir)
            .ok()
            .and_then(|c| SupabaseClient::load_saved_session(&c));
        if let Some(sess) = saved {
            let ui_w = ui.as_weak();
            let rt_c = rt.clone();
            tokio::spawn(async move {
                if let Ok(valid_sess) = client.ensure_valid_session(&sess).await {
                    let prof = client.get_profile(&valid_sess).await.ok().flatten();
                    start_supabase_session(ui_w, rt_c, cfg, valid_sess, prof);
                }
            });
        }
    }

    // Override HUD Microsoft login + Open Omega Login modal cleanly
    let hud_acts = ui.global::<HudActions>();
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        let stage_for_ms = stage.clone();
        hud_acts.on_login_microsoft(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudState>().set_account_dropdown_open(false);
                trigger_microsoft_device_flow(&w, rt_c.clone(), stage_for_ms.clone());
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        hud_acts.on_open_omega_login(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudState>().set_account_dropdown_open(false);
                w.global::<ModalState>().set_omega_error("".into());
                w.global::<ModalState>().set_omega_login_open(true);
            }
        });
    }

    // Accounts Screen Actions
    let acc_acts = ui.global::<AccountsActions>();
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        acc_acts.on_copy_friend_code(move || {
            if let Some(w) = ui_w.upgrade() {
                let code = w.global::<HudState>().get_omega_friend_code().to_string();
                if !code.is_empty() && copy_to_clipboard(&code) {
                    let msg = match active_lang(&rt_c.data_dir) {
                        Lang::Uk => format!("Код {code} скопійовано!"),
                        Lang::En => format!("Code {code} copied!"),
                        Lang::Ru => format!("Код {code} скопирован!"),
                    };
                    show_toast(&w, msg, false);
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        acc_acts.on_unlink_omega(move || {
            if let Some(w) = ui_w.upgrade() {
                if let Some(tx) = rt_c.realtime_tx.lock().unwrap().take() {
                    let _ = tx.send(RealtimeCommand::Shutdown);
                }
                *rt_c.session.lock().unwrap() = None;
                *rt_c.profile.lock().unwrap() = None;
                if let Ok(conn) = omega_core::db::init_db(&rt_c.data_dir) {
                    let _ = SupabaseClient::save_session(&conn, None);
                    let _ = omega_core::db::kv_delete(&conn, "supabase_session_v1");
                    let _ = omega_core::db::kv_delete(&conn, "supabase_profile_v1");
                }
                let hud = w.global::<HudState>();
                hud.set_omega_logged_in(false);
                hud.set_omega_username("".into());
                hud.set_omega_friend_code("".into());
                hud.set_friends_online_count(0);
                let lang = active_lang(&rt_c.data_dir);
                show_toast(
                    &w,
                    tr(lang, "Акаунт Omega відв'язано", "Аккаунт Omega отвязан", "Omega account unlinked"),
                    false,
                );
            }
        });
    }

    // Modal Actions (Omega Login + Ely.by Auth + MS Device Code)
    let mod_acts = ui.global::<ModalActions>();
    {
        let ui_w = ui.as_weak();
        mod_acts.on_close_omega_login(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<ModalState>().set_omega_login_open(false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        mod_acts.on_submit_omega_auth(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let ms = w.global::<ModalState>();
            let lang = active_lang(&rt_c.data_dir);
            let Some(cfg) = rt_c.supabase_cfg.clone() else {
                ms.set_omega_error(
                    tr(
                        lang,
                        "Не задано VITE_SUPABASE_URL / VITE_SUPABASE_ANON_KEY у .env",
                        "Не задан VITE_SUPABASE_URL / VITE_SUPABASE_ANON_KEY в .env",
                        "Missing VITE_SUPABASE_URL / VITE_SUPABASE_ANON_KEY in .env",
                    )
                    .into(),
                );
                return;
            };
            let email = ms.get_omega_email().trim().to_string();
            let pass = ms.get_omega_password().to_string();
            let nick = ms.get_omega_username().trim().to_string();
            let is_signup = ms.get_omega_is_signup();
            if email.is_empty() || pass.len() < 6 {
                ms.set_omega_error(
                    tr(
                        lang,
                        "Введіть email та пароль (мін. 6 символів)",
                        "Введите email и пароль (мин. 6 символов)",
                        "Enter email and password (min. 6 characters)",
                    )
                    .into(),
                );
                return;
            }
            ms.set_omega_busy(true);
            ms.set_omega_error("".into());

            let ui_inner = w.as_weak();
            let rt_inner = rt_c.clone();
            tokio::spawn(async move {
                let client = SupabaseClient::new(cfg.clone());
                let res = if is_signup {
                    let clean_nick = if nick.is_empty() { "Player".to_string() } else { nick };
                    client.sign_up(&email, &pass, &clean_nick).await
                } else {
                    client.sign_in(&email, &pass).await
                };
                match res {
                    Ok((sess, prof)) => {
                        start_supabase_session(ui_inner.clone(), rt_inner, cfg, sess, Some(prof));
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(win) = ui_inner.upgrade() {
                                let ms = win.global::<ModalState>();
                                ms.set_omega_busy(false);
                                ms.set_omega_login_open(false);
                                show_toast(
                                    &win,
                                    tr(
                                        lang,
                                        "Ласкаво просимо до Omega Network!",
                                        "Добро пожаловать в Omega Network!",
                                        "Welcome to Omega Network!",
                                    ),
                                    false,
                                );
                            }
                        });
                    }
                    Err(e) => {
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(win) = ui_inner.upgrade() {
                                let ms = win.global::<ModalState>();
                                ms.set_omega_busy(false);
                                ms.set_omega_error(e.into());
                            }
                        });
                    }
                }
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        mod_acts.on_close_ely_login(move || {
            if let Some(w) = ui_w.upgrade() {
                let ms = w.global::<ModalState>();
                if ms.get_ely_busy() { return; }
                ms.set_ely_login_open(false);
                ms.set_ely_error("".into());
            }
        });
    }
    mod_acts.on_open_ely_website(move || {
        let _ = omega_core::auth::open_ely_login_in_browser();
    });
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        let st_c = stage;
        mod_acts.on_submit_ely_auth(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let ms = w.global::<ModalState>();
            if ms.get_ely_busy() || w.global::<HudState>().get_active_account_type() == "microsoft"
            {
                return;
            }
            let nick = ms.get_ely_nickname().trim().to_string();
            if !is_valid_mc_nickname(&nick) {
                ms.set_ely_error(w.global::<I18n>().get_nick_validation_err());
                return;
            }
            ms.set_ely_busy(true);
            ms.set_ely_error("".into());

            let dir_u = rt_c.data_dir.clone();
            let ui_inner = w.as_weak();
            let st_u = st_c.clone();
            tokio::spawn(async move {
                let cache_path = dir_u
                    .join("skins_cache")
                    .join(format!("{}.png", nick.to_lowercase()));
                let skin_bytes = if let Ok(temporary) = tempfile::tempdir() {
                    let path = temporary.path().join("skin.png");
                    if matches!(omega_core::auth::fetch_ely_skin(&nick, &path).await, Ok(true)) {
                        std::fs::read(path).ok()
                    } else {
                        None
                    }
                } else {
                    None
                };
                let lang = active_lang(&dir_u);

                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        if win.global::<HudState>().get_active_account_type() == "microsoft" {
                            let ms = win.global::<ModalState>();
                            ms.set_ely_busy(false);
                            ms.set_ely_login_open(false);
                            return;
                        }
                        let ms = win.global::<ModalState>();
                        ms.set_ely_busy(false);
                        let result = omega_core::db::init_db(&dir_u)
                            .and_then(|mut conn| omega_core::db::add_ely_account(&mut conn, &nick));
                        let nick = match result {
                            Ok(Some(name)) => name,
                            Ok(None) => {
                                ms.set_ely_error(win.global::<I18n>().get_ely_offline_only());
                                return;
                            }
                            Err(error) => {
                                ms.set_ely_error(error.into());
                                return;
                            }
                        };
                        let has_skin_file = skin_bytes
                            .filter(|bytes| extract_skin_head_avatar(bytes).is_some())
                            .is_some_and(|bytes| {
                                std::fs::create_dir_all(dir_u.join("skins_cache"))
                                    .and_then(|()| std::fs::write(cache_path, bytes))
                                    .is_ok()
                            });

                        let s = mutate_and_save_settings(&dir_u, None, |cfg| {
                            cfg.select_skin_account(&nick);
                        });
                        sync_stage_skin(&st_u, &dir_u, &s);
                        sync_hud_accounts_and_shortcuts(
                            &win,
                            &dir_u,
                            &s.active_instance_id,
                            &s.active_account_name,
                        );
                        ms.set_ely_login_open(false);

                        let msg = if has_skin_file {
                            match lang {
                                Lang::Uk => format!("Ely.by профіль «{nick}» додано, скін завантажено!"),
                                Lang::En => format!("Ely.by profile \"{nick}\" saved & skin synced!"),
                                Lang::Ru => format!("Профиль Ely.by «{nick}» добавлен, скин загружен!"),
                            }
                        } else {
                            match lang {
                                Lang::Uk => format!("Ely.by профіль «{nick}» додано (стандартний скін)"),
                                Lang::En => format!("Ely.by profile \"{nick}\" saved (default skin)"),
                                Lang::Ru => format!("Профиль Ely.by «{nick}» добавлен (стандартный скин)"),
                            }
                        };
                        show_toast(&win, msg, false);
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        mod_acts.on_copy_and_open_device_url(move || {
            if let Some(w) = ui_w.upgrade() {
                let ms = w.global::<ModalState>();
                let code = ms.get_device_user_code().to_string();
                let url = ms.get_device_verify_url().to_string();
                let _ = copy_to_clipboard(&code);
                let _ = omega_core::util::open_url_in_os(&url);
                let msg = match active_lang(&rt_c.data_dir) {
                    Lang::Uk => format!("Код {code} скопійовано!"),
                    Lang::En => format!("Code {code} copied!"),
                    Lang::Ru => format!("Код {code} скопирован!"),
                };
                show_toast(&w, msg, false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        mod_acts.on_cancel_device_flow(move || {
            rt_c.ms_cancel.store(true, Ordering::SeqCst);
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudState>().set_ms_auth_busy(false);
                w.global::<ModalState>().set_device_modal_open(false);
            }
        });
    }

    // Servers Screen Actions
    let srv_acts = ui.global::<ServersActions>();
    refresh_and_ping_servers(ui, rt.data_dir.clone());
    {
        let ui_w = ui.as_weak();
        let dir_c = rt.data_dir.clone();
        srv_acts.on_refresh_all(move || {
            if let Some(w) = ui_w.upgrade() {
                refresh_and_ping_servers(&w, dir_c.clone());
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        srv_acts.on_quick_connect(move |host| {
            let clean = host.trim().to_string();
            if clean.is_empty() {
                return;
            }
            *rt_c.pending_quick_play.lock().unwrap() = Some(clean);
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudActions>().invoke_toggle_play();
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        srv_acts.on_open_add_modal(move || {
            if let Some(w) = ui_w.upgrade() {
                let ss = w.global::<ServersState>();
                ss.set_add_name("".into());
                ss.set_add_host("".into());
                ss.set_add_modal_open(true);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        srv_acts.on_close_add_modal(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<ServersState>().set_add_modal_open(false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = rt.data_dir.clone();
        srv_acts.on_submit_add_server(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let ss = w.global::<ServersState>();
            let name = ss.get_add_name().trim().to_string();
            let host_raw = ss.get_add_host().trim().to_string();
            if host_raw.is_empty() {
                return;
            }
            let title = if name.is_empty() {
                host_raw.clone()
            } else {
                name
            };
            if ss.get_add_to_instance() {
                let inst_id = load_or_init_settings(&dir_c).active_instance_id;
                let _ = omega_core::servers::add_instance_server(&dir_c, &inst_id, &title, &host_raw);
            } else if let Ok(conn) = omega_core::db::init_db(&dir_c) {
                let (h, p) = omega_core::launch::parse_server_address(&host_raw)
                    .unwrap_or_else(|| (host_raw.clone(), 25565));
                let _ = omega_core::db::save_server(
                    &conn,
                    &DbServer {
                        host: h,
                        port: p,
                        name: title,
                        favicon: None,
                    },
                );
            }
            ss.set_add_modal_open(false);
            refresh_and_ping_servers(&w, dir_c.clone());
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = rt.data_dir.clone();
        srv_acts.on_delete_server(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let ss = w.global::<ServersState>();
            let Some(row) = ss.get_servers().row_data(idx as usize) else { return };
            let host_str = row.host.to_string();
            if row.source == "instance" {
                let inst_id = load_or_init_settings(&dir_c).active_instance_id;
                let _ = omega_core::servers::delete_instance_server(&dir_c, &inst_id, &host_str);
            } else if let Ok(conn) = omega_core::db::init_db(&dir_c) {
                let (h, p) = omega_core::launch::parse_server_address(&host_str)
                    .unwrap_or_else(|| (host_str.clone(), 25565));
                let _ = omega_core::db::delete_server(&conn, &h, p);
            }
            refresh_and_ping_servers(&w, dir_c.clone());
        });
    }

    // Friends Screen Actions
    let fr_acts = ui.global::<FriendsActions>();
    {
        let ui_w = ui.as_weak();
        fr_acts.on_switch_tab(move |t| {
            if let Some(w) = ui_w.upgrade() {
                w.global::<FriendsState>().set_active_tab(t);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_copy_my_code(move || {
            if let Some(w) = ui_w.upgrade() {
                let c = w.global::<HudState>().get_omega_friend_code().to_string();
                if !c.is_empty() && copy_to_clipboard(&c) {
                    let msg = match active_lang(&rt_c.data_dir) {
                        Lang::Uk => format!("Код {c} скопійовано!"),
                        Lang::En => format!("Code {c} copied!"),
                        Lang::Ru => format!("Код {c} скопирован!"),
                    };
                    show_toast(&w, msg, false);
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_refresh(move || {
            let (Some(cfg), Some(sess)) = (rt_c.supabase_cfg.clone(), rt_c.session.lock().unwrap().clone()) else {
                return;
            };
            if let Some(w) = ui_w.upgrade() {
                w.global::<FriendsState>().set_loading(true);
            }
            let ui_inner = ui_w.clone();
            let rt_inner = rt_c.clone();
            tokio::spawn(async move {
                let client = SupabaseClient::new(cfg);
                if let Ok(fd) = client.load_friends(&sess).await {
                    *rt_inner.friends_data.lock().unwrap() = fd;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        w.global::<FriendsState>().set_loading(false);
                        rebuild_friends_ui(&w, &rt_inner);
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_join_friend(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let Some(row) = w.global::<FriendsState>().get_friends().row_data(idx as usize) else {
                return;
            };
            if !row.server_ip.is_empty() {
                *rt_c.pending_quick_play.lock().unwrap() = Some(row.server_ip.to_string());
                w.global::<HudActions>().invoke_toggle_play();
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_invite_friend(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let Some(row) = w.global::<FriendsState>().get_friends().row_data(idx as usize) else {
                return;
            };
            let Some(prof) = rt_c.profile.lock().unwrap().clone() else {
                return;
            };
            let host = w.global::<ServersState>().get_quick_connect_host().to_string();
            let host_port = if host.trim().is_empty() {
                "play.hypixel.net".to_string()
            } else {
                host
            };
            if let Some(tx) = rt_c.realtime_tx.lock().unwrap().as_ref() {
                let _ = tx.send(RealtimeCommand::SendInvite(InviteInfo {
                    from_id: prof.id,
                    from_name: prof.username,
                    host_port,
                    to_id: row.user_id.to_string(),
                }));
                let msg = match active_lang(&rt_c.data_dir) {
                    Lang::Uk => format!("Запрошення надіслано {}", row.username),
                    Lang::En => format!("Invite sent to {}", row.username),
                    Lang::Ru => format!("Приглашение отправлено {}", row.username),
                };
                show_toast(&w, msg, false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_open_chat_with(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let fs = w.global::<FriendsState>();
            let Some(row) = fs.get_friends().row_data(idx as usize) else { return };
            fs.set_active_chat_user_id(row.user_id.clone());
            fs.set_active_chat_username(row.username.clone());
            let msgs = rt_c
                .dm_history
                .lock()
                .unwrap()
                .get(row.user_id.as_str())
                .cloned()
                .unwrap_or_default();
            fs.set_chat_messages(ModelRc::new(VecModel::from(msgs)));
            fs.set_active_tab("chats".into());
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_send_chat_message(move |text| {
            let clean = text.trim().to_string();
            if clean.is_empty() {
                return;
            }
            let Some(w) = ui_w.upgrade() else { return };
            let fs = w.global::<FriendsState>();
            let to_id = fs.get_active_chat_user_id().to_string();
            if to_id.is_empty() {
                return;
            }
            let Some(prof) = rt_c.profile.lock().unwrap().clone() else {
                return;
            };
            let lang = active_lang(&rt_c.data_dir);
            let row = ChatMessageRow {
                from_me: true,
                sender_name: prof.username.clone().into(),
                text: clean.clone().into(),
                time: tr(lang, "щойно", "сейчас", "now").into(),
            };
            let mut hist = rt_c.dm_history.lock().unwrap();
            let list = hist.entry(to_id.clone()).or_default();
            list.push(row);
            fs.set_chat_messages(ModelRc::new(VecModel::from(list.clone())));
            fs.set_chat_input("".into());
            if let Some(tx) = rt_c.realtime_tx.lock().unwrap().as_ref() {
                let _ = tx.send(RealtimeCommand::SendDirectMessage(DirectChatMessage {
                    from_id: prof.id,
                    from_name: prof.username,
                    to_id,
                    text: clean,
                    timestamp_ms: 0,
                }));
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_search_users(move |q| {
            let (Some(cfg), Some(sess)) = (rt_c.supabase_cfg.clone(), rt_c.session.lock().unwrap().clone()) else {
                return;
            };
            let q_s = q.to_string();
            let ui_inner = ui_w.clone();
            tokio::spawn(async move {
                let client = SupabaseClient::new(cfg);
                if let Ok(found) = client.search_profiles(&sess, &q_s).await {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_inner.upgrade() {
                            let rows: Vec<SearchUserRow> = found
                                .into_iter()
                                .map(|p| SearchUserRow {
                                    user_id: p.id.into(),
                                    username: p.username.into(),
                                    friend_code: p.friend_code.into(),
                                    already_sent: false,
                                })
                                .collect();
                            w.global::<FriendsState>()
                                .set_search_results(ModelRc::new(VecModel::from(rows)));
                        }
                    });
                }
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_send_friend_request(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let m = w.global::<FriendsState>().get_search_results();
            let Some(mut row) = m.row_data(idx as usize) else { return };
            let (Some(cfg), Some(sess)) = (rt_c.supabase_cfg.clone(), rt_c.session.lock().unwrap().clone()) else {
                return;
            };
            let target_id = row.user_id.to_string();
            row.already_sent = true;
            m.set_row_data(idx as usize, row);
            tokio::spawn(async move {
                let client = SupabaseClient::new(cfg);
                let _ = client.send_friend_request(&sess, &target_id).await;
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_accept_request(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let Some(req) = w.global::<FriendsState>().get_requests().row_data(idx as usize) else {
                return;
            };
            let (Some(cfg), Some(sess)) = (rt_c.supabase_cfg.clone(), rt_c.session.lock().unwrap().clone()) else {
                return;
            };
            let fid = req.friendship_id.to_string();
            let ui_inner = ui_w.clone();
            let rt_inner = rt_c.clone();
            tokio::spawn(async move {
                let client = SupabaseClient::new(cfg);
                let _ = client.accept_friend_request(&sess, &fid).await;
                if let Ok(fd) = client.load_friends(&sess).await {
                    *rt_inner.friends_data.lock().unwrap() = fd;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        rebuild_friends_ui(&win, &rt_inner);
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_decline_request(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let Some(req) = w.global::<FriendsState>().get_requests().row_data(idx as usize) else {
                return;
            };
            let (Some(cfg), Some(sess)) = (rt_c.supabase_cfg.clone(), rt_c.session.lock().unwrap().clone()) else {
                return;
            };
            let fid = req.friendship_id.to_string();
            let ui_inner = ui_w.clone();
            let rt_inner = rt_c.clone();
            tokio::spawn(async move {
                let client = SupabaseClient::new(cfg);
                let _ = client.decline_friend_request(&sess, &fid).await;
                if let Ok(fd) = client.load_friends(&sess).await {
                    *rt_inner.friends_data.lock().unwrap() = fd;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        rebuild_friends_ui(&win, &rt_inner);
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_remove_friend(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let Some(fr) = w.global::<FriendsState>().get_friends().row_data(idx as usize) else {
                return;
            };
            let (Some(cfg), Some(sess)) = (rt_c.supabase_cfg.clone(), rt_c.session.lock().unwrap().clone()) else {
                return;
            };
            let fid = fr.user_id.to_string();
            let ui_inner = ui_w.clone();
            let rt_inner = rt_c.clone();
            tokio::spawn(async move {
                let client = SupabaseClient::new(cfg);
                let _ = client.remove_friend(&sess, &fid).await;
                if let Ok(fd) = client.load_friends(&sess).await {
                    *rt_inner.friends_data.lock().unwrap() = fd;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        rebuild_friends_ui(&win, &rt_inner);
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let rt_c = rt.clone();
        fr_acts.on_accept_invite(move || {
            if let Some(w) = ui_w.upgrade() {
                let fs = w.global::<FriendsState>();
                let ip = fs.get_invite_server_ip().to_string();
                fs.set_invite_visible(false);
                if !ip.is_empty() {
                    *rt_c.pending_quick_play.lock().unwrap() = Some(ip);
                    w.global::<HudActions>().invoke_toggle_play();
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        fr_acts.on_dismiss_invite(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<FriendsState>().set_invite_visible(false);
            }
        });
    }
}
