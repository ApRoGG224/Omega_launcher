use std::collections::HashMap;
use std::path::Path;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const FRIEND_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupabaseConfig {
    pub url: String,
    pub anon_key: String,
}

impl SupabaseConfig {
    /// Load Supabase configuration from environment variables or a local `.env` file.
    pub fn load(workspace_hint: Option<&Path>) -> Option<Self> {
        let mut url = std::env::var("VITE_SUPABASE_URL")
            .or_else(|_| std::env::var("OMEGA_SUPABASE_URL"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let mut key = std::env::var("VITE_SUPABASE_ANON_KEY")
            .or_else(|_| std::env::var("OMEGA_SUPABASE_ANON_KEY"))
            .unwrap_or_default()
            .trim()
            .to_string();

        if url.is_empty() || key.is_empty() {
            let mut candidates = vec![Path::new(".env").to_path_buf()];
            if let Some(hint) = workspace_hint {
                candidates.push(hint.join(".env"));
            }
            if let Ok(cwd) = std::env::current_dir() {
                let mut cur = Some(cwd.as_path());
                for _ in 0..5 {
                    if let Some(dir) = cur {
                        candidates.push(dir.join(".env"));
                        cur = dir.parent();
                    }
                }
            }
            if let Ok(exe) = std::env::current_exe() {
                let mut cur = exe.parent();
                for _ in 0..5 {
                    if let Some(dir) = cur {
                        candidates.push(dir.join(".env"));
                        cur = dir.parent();
                    }
                }
            }
            candidates.push(crate::util::app_data_root().join(".env"));

            for env_path in candidates {
                if let Ok(contents) = std::fs::read_to_string(&env_path) {
                    for line in contents.lines() {
                        let line = line.trim();
                        if line.is_empty() || line.starts_with('#') {
                            continue;
                        }
                        if let Some((k, v)) = line.split_once('=') {
                            let k = k.trim();
                            let v = v.trim().trim_matches('"').trim_matches('\'');
                            if (k == "VITE_SUPABASE_URL" || k == "OMEGA_SUPABASE_URL") && url.is_empty() {
                                url = v.to_string();
                            } else if (k == "VITE_SUPABASE_ANON_KEY" || k == "OMEGA_SUPABASE_ANON_KEY") && key.is_empty() {
                                key = v.to_string();
                            }
                        }
                    }
                }
                if !url.is_empty() && !key.is_empty() {
                    break;
                }
            }
        }

        if url.is_empty() || key.is_empty() {
            None
        } else {
            Some(Self {
                url: url.trim_end_matches('/').to_string(),
                anon_key: key,
            })
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OmegaProfile {
    pub id: String,
    pub username: String,
    pub friend_code: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupabaseSession {
    pub access_token: String,
    pub refresh_token: String,
    pub user_id: String,
    pub email: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum FriendStatus {
    Pending,
    Accepted,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum FriendDirection {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FriendEntry {
    pub id: String,
    pub username: String,
    pub friend_code: String,
    pub avatar_url: Option<String>,
    pub status: FriendStatus,
    pub direction: FriendDirection,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FriendsData {
    pub friends: Vec<FriendEntry>,
    pub requests: Vec<FriendEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceState {
    pub status: String, // "online" | "in_game"
    pub instance_name: Option<String>,
    pub server_host: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteInfo {
    pub from_id: String,
    pub from_name: String,
    pub host_port: String,
    pub to_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectChatMessage {
    pub from_id: String,
    pub from_name: String,
    pub to_id: String,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone)]
pub enum RealtimeEvent {
    PresenceSync(HashMap<String, PresenceState>),
    Invite(InviteInfo),
    DirectMessage(DirectChatMessage),
    Connected,
    Disconnected(String),
}

pub enum RealtimeCommand {
    TrackStatus(PresenceState),
    SendInvite(InviteInfo),
    SendDirectMessage(DirectChatMessage),
    Shutdown,
}

pub fn generate_friend_code() -> String {
    let raw = uuid::Uuid::new_v4();
    let bytes = raw.as_bytes();
    let mut code = String::from("OMG-");
    for &b in &bytes[..6] {
        let idx = (b as usize) % FRIEND_CODE_ALPHABET.len();
        code.push(FRIEND_CODE_ALPHABET[idx] as char);
    }
    code
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub struct SupabaseClient {
    pub config: SupabaseConfig,
    http: reqwest::Client,
}

impl SupabaseClient {
    pub fn new(config: SupabaseConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, http }
    }

    pub fn load_saved_session(conn: &rusqlite::Connection) -> Option<SupabaseSession> {
        let raw = crate::db::kv_get(conn, "omega_supabase_session").ok().flatten()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_session(conn: &rusqlite::Connection, session: Option<&SupabaseSession>) -> Result<(), String> {
        match session {
            Some(s) => {
                let raw = serde_json::to_string(s).map_err(|e| e.to_string())?;
                crate::db::kv_set(conn, "omega_supabase_session", &raw)
            }
            None => crate::db::kv_delete(conn, "omega_supabase_session"),
        }
    }

    pub(crate) async fn call_pack_rpc(
        &self, method: &str, payload: Value, token: Option<&str>,
    ) -> Result<Value, String> {
        let mut req = self.http
            .post(format!("{}/rest/v1/rpc/omega_{method}", self.config.url))
            .header("apikey", &self.config.anon_key)
            .json(&payload);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        let mut res = req.send().await.map_err(|_| "Supabase connection failed")?;
        match res.status().as_u16() {
            200..=299 => (),
            401 | 403 => return Err("Sign in to Omega again".into()),
            404 => return Err("Instance sharing is not enabled on this server".into()),
            429 => return Err("Too many requests. Try again later.".into()),
            code => return Err(format!("Supabase · HTTP {code}")),
        }
        let mut bytes = vec![];
        while let Some(chunk) = res.chunk().await.map_err(|_| "Incomplete response")? {
            if bytes.len() + chunk.len() > 524288 {
                return Err("Manifest too large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() { return Ok(Value::Null); }
        serde_json::from_slice(&bytes).map_err(|_| "Invalid server response".into())
    }

    pub async fn sign_up(
        &self,
        email: &str,
        username: &str,
        password: &str,
    ) -> Result<(SupabaseSession, OmegaProfile), String> {
        let url = format!("{}/auth/v1/signup", self.config.url);
        let res = self
            .http
            .post(&url)
            .header("apikey", &self.config.anon_key)
            .header("Content-Type", "application/json")
            .json(&json!({
                "email": email.trim(),
                "password": password,
                "data": { "username": username.trim() }
            }))
            .send()
            .await
            .map_err(|e| format!("Supabase signup request failed: {e}"))?;

        let status = res.status();
        let body: Value = res.json().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            let msg = body
                .get("msg")
                .or_else(|| body.get("error_description"))
                .or_else(|| body.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("Registration failed");
            return Err(msg.to_string());
        }

        let access_token = body
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or("Регистрация требует подтверждения email в настройках Supabase (или проверьте почту)")?
            .to_string();
        let refresh_token = body
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let expires_in = body.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3600);
        let user_id = body
            .pointer("/user/id")
            .and_then(|v| v.as_str())
            .ok_or("Missing user id in response")?
            .to_string();

        let session = SupabaseSession {
            access_token,
            refresh_token,
            user_id: user_id.clone(),
            email: email.trim().to_string(),
            expires_at: now_unix() + expires_in,
        };

        for _ in 0..5 {
            let code = generate_friend_code();
            let ins_url = format!("{}/rest/v1/profiles", self.config.url);
            let ins_res = self
                .http
                .post(&ins_url)
                .header("apikey", &self.config.anon_key)
                .bearer_auth(&session.access_token)
                .header("Content-Type", "application/json")
                .header("Prefer", "return=minimal")
                .json(&json!({
                    "id": user_id,
                    "username": username.trim(),
                    "friend_code": code,
                }))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if ins_res.status().is_success() {
                return Ok((
                    session,
                    OmegaProfile {
                        id: user_id,
                        username: username.trim().to_string(),
                        friend_code: code,
                        avatar_url: None,
                    },
                ));
            }
        }

        Err("Could not generate a unique friend code".to_string())
    }

    pub async fn sign_in(
        &self,
        email: &str,
        password: &str,
    ) -> Result<(SupabaseSession, OmegaProfile), String> {
        let url = format!("{}/auth/v1/token?grant_type=password", self.config.url);
        let res = self
            .http
            .post(&url)
            .header("apikey", &self.config.anon_key)
            .header("Content-Type", "application/json")
            .json(&json!({
                "email": email.trim(),
                "password": password,
            }))
            .send()
            .await
            .map_err(|e| format!("Supabase login request failed: {e}"))?;

        let status = res.status();
        let body: Value = res.json().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            let msg = body
                .get("error_description")
                .or_else(|| body.get("msg"))
                .or_else(|| body.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("Invalid email or password");
            return Err(msg.to_string());
        }

        let session = parse_session_from_json(&body, email.trim())?;
        let profile = self
            .get_profile(&session)
            .await?
            .ok_or("Profile not found for this Omega account")?;
        Ok((session, profile))
    }

    pub async fn refresh_session(&self, session: &SupabaseSession) -> Result<SupabaseSession, String> {
        let url = format!("{}/auth/v1/token?grant_type=refresh_token", self.config.url);
        let res = self
            .http
            .post(&url)
            .header("apikey", &self.config.anon_key)
            .header("Content-Type", "application/json")
            .json(&json!({ "refresh_token": session.refresh_token }))
            .send()
            .await
            .map_err(|e| format!("Supabase token refresh failed: {e}"))?;

        let status = res.status();
        let body: Value = res.json().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("Session expired ({status})"));
        }
        parse_session_from_json(&body, &session.email)
    }

    pub async fn ensure_valid_session(&self, session: &SupabaseSession) -> Result<SupabaseSession, String> {
        if session.expires_at > now_unix() + 60 {
            return Ok(session.clone());
        }
        self.refresh_session(session).await
    }

    pub async fn sign_out(&self, access_token: &str) -> Result<(), String> {
        let url = format!("{}/auth/v1/logout", self.config.url);
        let _ = self
            .http
            .post(&url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(access_token)
            .send()
            .await;
        Ok(())
    }

    pub async fn get_profile(&self, session: &SupabaseSession) -> Result<Option<OmegaProfile>, String> {
        let url = format!(
            "{}/rest/v1/profiles?select=id,username,friend_code,avatar_url&id=eq.{}",
            self.config.url,
            urlencoding::encode(&session.user_id)
        );
        let res = self
            .http
            .get(&url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(&session.access_token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Profile fetch error ({})", res.status()));
        }
        let rows: Vec<Value> = res.json().await.map_err(|e| e.to_string())?;
        Ok(rows.first().and_then(row_to_profile))
    }

    pub async fn update_avatar(
        &self,
        session: &SupabaseSession,
        data_url: &str,
    ) -> Result<(), String> {
        let url = format!(
            "{}/rest/v1/profiles?id=eq.{}",
            self.config.url,
            urlencoding::encode(&session.user_id)
        );
        let res = self
            .http
            .patch(&url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(&session.access_token)
            .header("Content-Type", "application/json")
            .json(&json!({ "avatar_url": data_url }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Failed to update avatar ({})", res.status()));
        }
        Ok(())
    }

    pub async fn search_profiles(
        &self,
        session: &SupabaseSession,
        query: &str,
    ) -> Result<Vec<OmegaProfile>, String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/rest/v1/rpc/search_profiles", self.config.url);
        let res = self
            .http
            .post(&url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(&session.access_token)
            .header("Content-Type", "application/json")
            .json(&json!({ "query": trimmed }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Search profiles error ({})", res.status()));
        }
        let rows: Vec<Value> = res.json().await.map_err(|e| e.to_string())?;
        Ok(rows.iter().filter_map(row_to_profile).collect())
    }

    pub async fn load_friends(&self, session: &SupabaseSession) -> Result<FriendsData, String> {
        let me = &session.user_id;
        let filter = format!("(user_id.eq.{me},friend_id.eq.{me})");
        let url = format!(
            "{}/rest/v1/friends?select=user_id,friend_id,status&or={}",
            self.config.url,
            urlencoding::encode(&filter)
        );
        let res = self
            .http
            .get(&url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(&session.access_token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Failed to load friends ({})", res.status()));
        }
        let rows: Vec<Value> = res.json().await.map_err(|e| e.to_string())?;
        if rows.is_empty() {
            return Ok(FriendsData::default());
        }

        let mut ids: Vec<String> = Vec::new();
        for r in &rows {
            let uid = r.get("user_id").and_then(|v| v.as_str()).unwrap_or("");
            let fid = r.get("friend_id").and_then(|v| v.as_str()).unwrap_or("");
            let other = if uid == me { fid } else { uid };
            if !other.is_empty() && !ids.iter().any(|x| x == other) {
                ids.push(other.to_string());
            }
        }
        if ids.is_empty() {
            return Ok(FriendsData::default());
        }

        let in_clause = format!("({})", ids.join(","));
        let prof_url = format!(
            "{}/rest/v1/profiles?select=id,username,friend_code,avatar_url&id=in.{}",
            self.config.url,
            urlencoding::encode(&in_clause)
        );
        let prof_res = self
            .http
            .get(&prof_url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(&session.access_token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let prof_rows: Vec<Value> = if prof_res.status().is_success() {
            prof_res.json().await.unwrap_or_default()
        } else {
            Vec::new()
        };

        let by_id: HashMap<String, OmegaProfile> = prof_rows
            .iter()
            .filter_map(row_to_profile)
            .map(|p| (p.id.clone(), p))
            .collect();

        let mut friends = Vec::new();
        let mut requests = Vec::new();

        for row in rows {
            let uid = row.get("user_id").and_then(|v| v.as_str()).unwrap_or("");
            let fid = row.get("friend_id").and_then(|v| v.as_str()).unwrap_or("");
            let status_str = row.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
            let is_outgoing = uid == me;
            let counterpart = if is_outgoing { fid } else { uid };
            let Some(profile) = by_id.get(counterpart) else { continue };

            let entry = FriendEntry {
                id: profile.id.clone(),
                username: profile.username.clone(),
                friend_code: profile.friend_code.clone(),
                avatar_url: profile.avatar_url.clone(),
                status: if status_str == "accepted" {
                    FriendStatus::Accepted
                } else {
                    FriendStatus::Pending
                },
                direction: if is_outgoing {
                    FriendDirection::Outgoing
                } else {
                    FriendDirection::Incoming
                },
            };

            if entry.status == FriendStatus::Accepted {
                friends.push(entry);
            } else {
                requests.push(entry);
            }
        }

        friends.sort_by(|a, b| a.username.to_lowercase().cmp(&b.username.to_lowercase()));
        Ok(FriendsData { friends, requests })
    }

    pub async fn send_friend_request(
        &self,
        session: &SupabaseSession,
        friend_id: &str,
    ) -> Result<(), String> {
        let url = format!("{}/rest/v1/friends", self.config.url);
        let res = self
            .http
            .post(&url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(&session.access_token)
            .header("Content-Type", "application/json")
            .json(&json!({
                "user_id": session.user_id,
                "friend_id": friend_id,
                "status": "pending",
            }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Failed to send friend request ({})", res.status()));
        }
        Ok(())
    }

    pub async fn accept_friend_request(
        &self,
        session: &SupabaseSession,
        friend_id: &str,
    ) -> Result<(), String> {
        let url = format!(
            "{}/rest/v1/friends?user_id=eq.{}&friend_id=eq.{}",
            self.config.url,
            urlencoding::encode(friend_id),
            urlencoding::encode(&session.user_id)
        );
        let res = self
            .http
            .patch(&url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(&session.access_token)
            .header("Content-Type", "application/json")
            .json(&json!({ "status": "accepted" }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Failed to accept request ({})", res.status()));
        }
        Ok(())
    }

    pub async fn decline_friend_request(
        &self,
        session: &SupabaseSession,
        friend_id: &str,
    ) -> Result<(), String> {
        let url = format!(
            "{}/rest/v1/friends?user_id=eq.{}&friend_id=eq.{}",
            self.config.url,
            urlencoding::encode(friend_id),
            urlencoding::encode(&session.user_id)
        );
        let res = self
            .http
            .delete(&url)
            .header("apikey", &self.config.anon_key)
            .bearer_auth(&session.access_token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("Failed to decline request ({})", res.status()));
        }
        Ok(())
    }

    pub async fn remove_friend(
        &self,
        session: &SupabaseSession,
        friend_id: &str,
    ) -> Result<(), String> {
        let u1 = format!(
            "{}/rest/v1/friends?user_id=eq.{}&friend_id=eq.{}",
            self.config.url,
            urlencoding::encode(&session.user_id),
            urlencoding::encode(friend_id)
        );
        let u2 = format!(
            "{}/rest/v1/friends?user_id=eq.{}&friend_id=eq.{}",
            self.config.url,
            urlencoding::encode(friend_id),
            urlencoding::encode(&session.user_id)
        );
        for url in [u1, u2] {
            let _ = self
                .http
                .delete(&url)
                .header("apikey", &self.config.anon_key)
                .bearer_auth(&session.access_token)
                .send()
                .await;
        }
        Ok(())
    }

    /// Spawn a background Phoenix WebSocket loop connecting to Supabase Realtime `presence:omega`.
    pub fn spawn_realtime(
        &self,
        session: SupabaseSession,
        event_tx: mpsc::UnboundedSender<RealtimeEvent>,
    ) -> mpsc::UnboundedSender<RealtimeCommand> {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<RealtimeCommand>();
        let base_ws = self
            .config
            .url
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        let ws_url = format!(
            "{base_ws}/realtime/v1/websocket?apikey={}&vsn=1.0.0",
            urlencoding::encode(&self.config.anon_key)
        );
        let my_id = session.user_id.clone();
        let access_token = session.access_token.clone();

        tokio::spawn(async move {
            let Ok((ws_stream, _)) = connect_async(&ws_url).await else {
                let _ = event_tx.send(RealtimeEvent::Disconnected("WebSocket connection failed".to_string()));
                return;
            };
            let (mut write, mut read) = ws_stream.split();
            let mut msg_ref = 1u64;
            let mut next_ref = || {
                let r = msg_ref.to_string();
                msg_ref += 1;
                r
            };

            let join_msg = json!({
                "topic": "realtime:presence:omega",
                "event": "phx_join",
                "payload": {
                    "config": {
                        "broadcast": { "self": false },
                        "presence": { "key": my_id }
                    },
                    "access_token": access_token
                },
                "ref": next_ref()
            });
            if write.send(Message::Text(join_msg.to_string().into())).await.is_err() {
                return;
            }
            let _ = event_tx.send(RealtimeEvent::Connected);

            let mut presences: HashMap<String, PresenceState> = HashMap::new();
            let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(25));

            loop {
                tokio::select! {
                    _ = heartbeat.tick() => {
                        let hb = json!({
                            "topic": "phoenix",
                            "event": "heartbeat",
                            "payload": {},
                            "ref": next_ref()
                        });
                        if write.send(Message::Text(hb.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            RealtimeCommand::TrackStatus(status) => {
                                let msg = json!({
                                    "topic": "realtime:presence:omega",
                                    "event": "presence",
                                    "payload": {
                                        "type": "presence",
                                        "event": "track",
                                        "payload": status
                                    },
                                    "ref": next_ref()
                                });
                                let _ = write.send(Message::Text(msg.to_string().into())).await;
                            }
                            RealtimeCommand::SendInvite(invite) => {
                                let msg = json!({
                                    "topic": "realtime:presence:omega",
                                    "event": "broadcast",
                                    "payload": {
                                        "type": "broadcast",
                                        "event": "invite",
                                        "payload": invite
                                    },
                                    "ref": next_ref()
                                });
                                let _ = write.send(Message::Text(msg.to_string().into())).await;
                            }
                            RealtimeCommand::SendDirectMessage(dm) => {
                                let msg = json!({
                                    "topic": "realtime:presence:omega",
                                    "event": "broadcast",
                                    "payload": {
                                        "type": "broadcast",
                                        "event": "dm",
                                        "payload": dm
                                    },
                                    "ref": next_ref()
                                });
                                let _ = write.send(Message::Text(msg.to_string().into())).await;
                            }
                            RealtimeCommand::Shutdown => break,
                        }
                    }
                    incoming = read.next() => {
                        match incoming {
                            Some(Ok(Message::Text(txt))) => {
                                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                                    let event = v.get("event").and_then(|e| e.as_str()).unwrap_or("");
                                    let payload = v.get("payload").cloned().unwrap_or(Value::Null);
                                    match event {
                                        "presence_state" => {
                                            presences.clear();
                                            apply_presence_map(&payload, &mut presences);
                                            let _ = event_tx.send(RealtimeEvent::PresenceSync(presences.clone()));
                                        }
                                        "presence_diff" => {
                                            if let Some(leaves) = payload.get("leaves").and_then(|l| l.as_object()) {
                                                for k in leaves.keys() {
                                                    presences.remove(k);
                                                }
                                            }
                                            if let Some(joins) = payload.get("joins") {
                                                apply_presence_map(joins, &mut presences);
                                            }
                                            let _ = event_tx.send(RealtimeEvent::PresenceSync(presences.clone()));
                                        }
                                        "broadcast" => {
                                            let b_ev = payload.get("event").and_then(|e| e.as_str()).unwrap_or("");
                                            let inner = payload.get("payload").cloned().unwrap_or(Value::Null);
                                            if b_ev == "invite" {
                                                if let Ok(inv) = serde_json::from_value::<InviteInfo>(inner) {
                                                    if inv.to_id == my_id && inv.from_id != my_id {
                                                        let _ = event_tx.send(RealtimeEvent::Invite(inv));
                                                    }
                                                }
                                            } else if b_ev == "dm" {
                                                if let Ok(dm) = serde_json::from_value::<DirectChatMessage>(inner) {
                                                    if dm.to_id == my_id && dm.from_id != my_id {
                                                        let _ = event_tx.send(RealtimeEvent::DirectMessage(dm));
                                                    }
                                                }
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                            _ => {}
                        }
                    }
                }
            }
            let _ = event_tx.send(RealtimeEvent::Disconnected("Realtime closed".to_string()));
        });

        cmd_tx
    }
}

fn apply_presence_map(obj: &Value, target: &mut HashMap<String, PresenceState>) {
    let Some(map) = obj.as_object() else { return };
    for (uid, entry) in map {
        if let Some(metas) = entry.get("metas").and_then(|m| m.as_array()) {
            if let Some(last) = metas.last() {
                let status = last.get("status").and_then(|s| s.as_str()).unwrap_or("online").to_string();
                let instance_name = last.get("instance_name").or_else(|| last.get("instanceName")).and_then(|s| s.as_str()).map(str::to_string);
                let server_host = last.get("server_host").or_else(|| last.get("serverHost")).and_then(|s| s.as_str()).map(str::to_string);
                target.insert(uid.clone(), PresenceState { status, instance_name, server_host });
            }
        }
    }
}

fn parse_session_from_json(body: &Value, email: &str) -> Result<SupabaseSession, String> {
    let access_token = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or("Missing access_token")?
        .to_string();
    let refresh_token = body
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expires_in = body.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3600);
    let user_id = body
        .pointer("/user/id")
        .and_then(|v| v.as_str())
        .ok_or("Missing user id")?
        .to_string();
    Ok(SupabaseSession {
        access_token,
        refresh_token,
        user_id,
        email: email.to_string(),
        expires_at: now_unix() + expires_in,
    })
}

fn row_to_profile(row: &Value) -> Option<OmegaProfile> {
    let id = row.get("id").and_then(|v| v.as_str())?.to_string();
    let username = row.get("username").and_then(|v| v.as_str())?.to_string();
    let friend_code = row.get("friend_code").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let avatar_url = row.get("avatar_url").and_then(|v| v.as_str()).map(str::to_string);
    Some(OmegaProfile {
        id,
        username,
        friend_code,
        avatar_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_friend_code_format() {
        let code = generate_friend_code();
        assert!(code.starts_with("OMG-"));
        assert_eq!(code.len(), 10);
        assert!(code[4..].bytes().all(|b| FRIEND_CODE_ALPHABET.contains(&b)));
    }
}
