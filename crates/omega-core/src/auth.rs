use std::error::Error;
use std::path::Path;

use base64::Engine as _;
use reqwest::header::{ACCEPT, ACCEPT_ENCODING};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::util::{emit_log, LogCb};

const CLIENT_ID: &str = "00000000402b5328";
const REDIRECT_URI: &str = "https://login.live.com/oauth20_desktop.srf";

fn auth_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(45))
        .build()
        .map_err(|e| format!("Auth client setup failed: {e}"))
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_reqwest_error(context: &str, err: &reqwest::Error) -> String {
    let mut details = Vec::new();
    if err.is_connect() { details.push("connect"); }
    if err.is_timeout() { details.push("timeout"); }
    if err.is_request() { details.push("request"); }
    if err.is_body() { details.push("body"); }
    if err.is_decode() { details.push("decode"); }
    let kind = if details.is_empty() { "unknown".to_string() } else { details.join(", ") };
    let source = err.source().map(|e| e.to_string()).unwrap_or_default();
    if source.is_empty() {
        format!("{context} failed ({kind}): {err}")
    } else {
        format!("{context} failed ({kind}): {err}; source: {source}")
    }
}

async fn json_response(res: reqwest::Response, context: &str) -> Result<Value, String> {
    let status = res.status();
    let bytes = res
        .bytes()
        .await
        .map_err(|e| format!("{context} response read failed ({status}): {e}"))?;
    let body = String::from_utf8_lossy(&bytes);
    if !status.is_success() {
        return Err(format!("{context} failed ({status}): {body}"));
    }
    serde_json::from_slice::<Value>(&bytes).map_err(|e| {
        let preview: String = body.chars().take(500).collect();
        format!("{context} returned invalid JSON ({status}): {e}; body: {preview}")
    })
}

async fn send_with_retry(
    build_request: impl Fn() -> reqwest::RequestBuilder,
    context: &str,
    on_log: LogCb<'_>,
) -> Result<reqwest::Response, String> {
    let mut last_error: Option<reqwest::Error> = None;
    for attempt in 0..3 {
        emit_log(on_log, &format!("[auth/INFO] {context} attempt {}...", attempt + 1));
        match build_request().send().await {
            Ok(res) => return Ok(res),
            Err(e) if e.is_connect() || e.is_timeout() => {
                last_error = Some(e);
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(750 * (attempt + 1) as u64)).await;
                }
            }
            Err(e) => return Err(format_reqwest_error(context, &e)),
        }
    }
    let err = last_error.expect("retry loop must set last_error");
    Err(format!("{context} failed after 3 attempts: {}", format_reqwest_error(context, &err)))
}

pub fn read_cached_auth(data_dir: &Path) -> Option<Value> {
    let path = data_dir.join("ms_auth.json");
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write_cached_auth(data_dir: &Path, auth: &Value) -> Result<(), String> {
    let path = data_dir.join("ms_auth.json");
    let text = serde_json::to_string_pretty(auth).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

pub fn logout_microsoft(data_dir: &Path) -> Result<(), String> {
    let path = data_dir.join("ms_auth.json");
    match std::fs::remove_file(&path) {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

pub fn get_cached_microsoft_account(data_dir: &Path) -> Option<MinecraftAccountSummary> {
    let json = read_cached_auth(data_dir)?;
    let name = json.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let uuid = json.get("uuid").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if name.is_empty() {
        None
    } else {
        Some(MinecraftAccountSummary { name, uuid })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MinecraftAccountSummary {
    pub name: String,
    pub uuid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCodeResponse {
    pub user_code: String,
    pub device_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

pub async fn initiate_device_code() -> Result<DeviceCodeResponse, String> {
    let client = auth_client()?;
    let res = client
        .post("https://login.live.com/oauth20_connect.srf")
        .header(ACCEPT, "application/json")
        .form(&[
            ("client_id", CLIENT_ID),
            ("scope", "XboxLive.signin offline_access"),
            ("response_type", "device_code"),
        ])
        .send()
        .await
        .map_err(|e| format!("Device code request failed: {e}"))?;

    let json = json_response(res, "Device code init").await?;
    let user_code = json.get("user_code").and_then(|v| v.as_str()).ok_or("No user_code")?.to_string();
    let device_code = json.get("device_code").and_then(|v| v.as_str()).ok_or("No device_code")?.to_string();
    let verification_uri = json
        .get("verification_uri")
        .and_then(|v| v.as_str())
        .unwrap_or("https://microsoft.com/link")
        .to_string();
    let expires_in = json.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(900);
    let interval = json.get("interval").and_then(|v| v.as_u64()).unwrap_or(5);

    Ok(DeviceCodeResponse {
        user_code,
        device_code,
        verification_uri,
        expires_in,
        interval,
    })
}

pub async fn poll_device_code(device_code: &str) -> Result<Option<(String, String, u64)>, String> {
    let client = auth_client()?;
    let res = client
        .post("https://login.live.com/oauth20_token.srf")
        .header(ACCEPT, "application/json")
        .form(&[
            ("client_id", CLIENT_ID),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("device_code", device_code),
        ])
        .send()
        .await
        .map_err(|e| format!("Polling failed: {e}"))?;

    let json: Value = res.json().await.map_err(|e| format!("Invalid JSON: {e}"))?;
    if let Some(error) = json.get("error").and_then(|v| v.as_str()) {
        if error == "authorization_pending" || error == "slow_down" {
            return Ok(None);
        }
        return Err(format!("Device code auth error: {error}"));
    }

    let access_token = json.get("access_token").and_then(|v| v.as_str()).ok_or("No access_token")?.to_string();
    let refresh_token = json.get("refresh_token").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let expires_in = json.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3600);
    Ok(Some((access_token, refresh_token, expires_in)))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MinecraftProfile {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
}

async fn xbox_authenticate(client: &reqwest::Client, ms_token: &str, on_log: LogCb<'_>) -> Result<(String, String), String> {
    let xbl_res = send_with_retry(
        || {
            client
                .post("https://user.auth.xboxlive.com/user/authenticate")
                .header(ACCEPT, "application/json")
                .json(&json!({
                    "Properties": {
                        "AuthMethod": "RPS",
                        "SiteName": "user.auth.xboxlive.com",
                        "RpsTicket": format!("d={ms_token}")
                    },
                    "RelyingParty": "http://auth.xboxlive.com",
                    "TokenType": "JWT"
                }))
        },
        "XBL auth",
        on_log,
    )
    .await?;
    let xbl_json = json_response(xbl_res, "XBL auth").await?;
    let xbl_token = xbl_json.get("Token").and_then(|v| v.as_str()).ok_or("No XBL token")?.to_string();

    let xsts_res = send_with_retry(
        || {
            client
                .post("https://xsts.auth.xboxlive.com/xsts/authorize")
                .header(ACCEPT, "application/json")
                .header("x-xbl-contract-version", "1")
                .json(&json!({
                    "Properties": {
                        "SandboxId": "RETAIL",
                        "UserTokens": [xbl_token.as_str()]
                    },
                    "RelyingParty": "rp://api.minecraftservices.com/",
                    "TokenType": "JWT"
                }))
        },
        "XSTS auth",
        on_log,
    )
    .await?;
    let xsts_json = json_response(xsts_res, "XSTS auth").await?;
    let xsts_token = xsts_json.get("Token").and_then(|v| v.as_str()).ok_or("No XSTS token")?.to_string();
    let uhs = xsts_json
        .pointer("/DisplayClaims/xui/0/uhs")
        .and_then(|v| v.as_str())
        .ok_or("No user hash (uhs)")?
        .to_string();

    Ok((xsts_token, uhs))
}

pub async fn complete_minecraft_auth(microsoft_token: &str) -> Result<MinecraftProfile, String> {
    complete_minecraft_auth_with_log(microsoft_token, None).await
}

pub async fn complete_minecraft_auth_with_log(
    microsoft_token: &str,
    on_log: LogCb<'_>,
) -> Result<MinecraftProfile, String> {
    let client = auth_client()?;
    let (xsts_token, uhs) = xbox_authenticate(&client, microsoft_token, on_log).await?;

    let identity_token = format!("XBL3.0 x={uhs};{xsts_token}");
    let mc_res = send_with_retry(
        || {
            client
                .post("https://api.minecraftservices.com/authentication/login_with_xbox")
                .header(ACCEPT, "application/json")
                .header(ACCEPT_ENCODING, "identity")
                .json(&json!({ "identityToken": identity_token }))
        },
        "Minecraft login",
        on_log,
    )
    .await?;
    let mc_json = json_response(mc_res, "Minecraft login").await?;
    let access_token = mc_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or("No Minecraft access token")?
        .to_string();

    let prof_res = send_with_retry(
        || {
            client
                .get("https://api.minecraftservices.com/minecraft/profile")
                .header(ACCEPT, "application/json")
                .header(ACCEPT_ENCODING, "identity")
                .bearer_auth(&access_token)
        },
        "Minecraft profile fetch",
        on_log,
    )
    .await?;
    let prof_json = json_response(prof_res, "Minecraft profile").await?;
    let name = prof_json
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or("This account does not own Minecraft or has no profile name.")?
        .to_string();
    let uuid = prof_json.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();

    Ok(MinecraftProfile { name, uuid, access_token })
}

pub async fn try_refresh_cached_token(data_dir: &Path, on_log: LogCb<'_>) -> Result<bool, String> {
    try_refresh_cached_token_internal(data_dir, false, on_log).await
}

pub async fn try_refresh_cached_token_forced(data_dir: &Path, on_log: LogCb<'_>) -> Result<bool, String> {
    try_refresh_cached_token_internal(data_dir, true, on_log).await
}

async fn try_refresh_cached_token_internal(
    data_dir: &Path,
    force: bool,
    on_log: LogCb<'_>,
) -> Result<bool, String> {
    let Some(json) = read_cached_auth(data_dir) else {
        return Ok(false);
    };
    let Some(refresh_token) = json.get("refresh_token").and_then(|v| v.as_str()) else {
        return Ok(false);
    };
    if refresh_token.is_empty() {
        return Ok(false);
    }
    let expired = json
        .get("expires_on")
        .and_then(|v| v.as_u64())
        .map(|exp| exp <= now_unix())
        .unwrap_or(true);
    if !force && !expired {
        return Ok(false);
    }

    let is_device_flow = json.get("auth_flow").and_then(|v| v.as_str()) == Some("device_code");
    let client = auth_client()?;
    let res = send_with_retry(
        || {
            let mut form = vec![
                ("client_id", CLIENT_ID),
                ("refresh_token", refresh_token),
                ("grant_type", "refresh_token"),
                ("scope", "XboxLive.signin offline_access"),
            ];
            if !is_device_flow {
                form.push(("redirect_uri", REDIRECT_URI));
            }
            client
                .post("https://login.live.com/oauth20_token.srf")
                .header(ACCEPT, "application/json")
                .header(ACCEPT_ENCODING, "identity")
                .form(&form)
        },
        "Token refresh",
        on_log,
    )
    .await?;

    let data = json_response(res, "Token refresh").await?;
    let ms_access = data
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or("No access_token in refresh response")?
        .to_string();
    let new_refresh = data
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| refresh_token.to_string());
    let expires_in = data.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3600);

    let prof = complete_minecraft_auth_with_log(&ms_access, on_log).await?;
    let mut updated = json;
    updated["access_token"] = Value::String(prof.access_token);
    updated["name"] = Value::String(prof.name);
    updated["uuid"] = Value::String(prof.uuid);
    updated["refresh_token"] = Value::String(new_refresh);
    updated["expires_on"] = Value::Number(serde_json::Number::from(now_unix() + expires_in));
    write_cached_auth(data_dir, &updated)?;
    Ok(true)
}

/// Execute an authorized Mojang API request, automatically refreshing an expired token once on 401.
async fn send_authorized_with_refresh(
    data_dir: &Path,
    context: &str,
    on_log: LogCb<'_>,
    build_req: impl Fn(&reqwest::Client, &str) -> Result<reqwest::RequestBuilder, String>,
) -> Result<reqwest::Response, String> {
    try_refresh_cached_token(data_dir, on_log).await?;
    let auth = read_cached_auth(data_dir).ok_or("NO_MICROSOFT_ACCOUNT")?;
    let token = auth
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or("NO_MICROSOFT_ACCOUNT")?
        .to_string();

    let client = auth_client()?;
    let mut res = build_req(&client, &token)?
        .send()
        .await
        .map_err(|e| format_reqwest_error(context, &e))?;

    if res.status() == reqwest::StatusCode::UNAUTHORIZED {
        emit_log(on_log, "[auth/INFO] Token expired (401), refreshing Microsoft authorization...");
        if try_refresh_cached_token_forced(data_dir, on_log).await.is_ok() {
            if let Some(fresh) = read_cached_auth(data_dir) {
                if let Some(fresh_tok) = fresh.get("access_token").and_then(|v| v.as_str()) {
                    res = build_req(&client, fresh_tok)?
                        .send()
                        .await
                        .map_err(|e| format_reqwest_error(context, &e))?;
                }
            }
        }
    }

    Ok(res)
}

pub async fn get_microsoft_skin(
    data_dir: &Path,
    username: &str,
    on_log: LogCb<'_>,
) -> Result<Option<String>, String> {
    let auth = read_cached_auth(data_dir).ok_or("Microsoft account is not cached")?;
    let cached_name = auth.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if cached_name != username {
        return Err("Cached Microsoft account does not match the selected account".to_string());
    }

    let res = send_authorized_with_refresh(data_dir, "Microsoft skin profile", on_log, |c, tok| {
        Ok(c.get("https://api.minecraftservices.com/minecraft/profile")
            .header(ACCEPT, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .bearer_auth(tok))
    })
    .await?;
    let profile = json_response(res, "Microsoft skin profile").await?;

    Ok(profile
        .get("skins")
        .and_then(|v| v.as_array())
        .and_then(|skins| {
            skins.iter().find_map(|skin| {
                skin.get("url")
                    .and_then(|v| v.as_str())
                    .filter(|url| !url.is_empty())
                    .map(|url| url.replacen("http://", "https://", 1))
            })
        }))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MicrosoftCapeItem {
    pub id: String,
    pub state: String,
    pub url: String,
    pub alias: String,
}

pub async fn get_microsoft_capes(
    data_dir: &Path,
    on_log: LogCb<'_>,
) -> Result<Vec<MicrosoftCapeItem>, String> {
    let res = send_authorized_with_refresh(data_dir, "Microsoft capes profile", on_log, |c, tok| {
        Ok(c.get("https://api.minecraftservices.com/minecraft/profile")
            .header(ACCEPT, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .bearer_auth(tok))
    })
    .await?;
    let profile = json_response(res, "Microsoft capes profile").await?;

    let mut capes = Vec::new();
    if let Some(cape_list) = profile.get("capes").and_then(|v| v.as_array()) {
        for c in cape_list {
            let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let state = c.get("state").and_then(|v| v.as_str()).unwrap_or("INACTIVE").to_string();
            let raw_url = c.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let alias = c.get("alias").and_then(|v| v.as_str()).unwrap_or("Official Cape").to_string();
            if !id.is_empty() && !raw_url.is_empty() {
                capes.push(MicrosoftCapeItem {
                    id,
                    state,
                    url: raw_url.replacen("http://", "https://", 1),
                    alias,
                });
            }
        }
    }
    Ok(capes)
}

pub async fn equip_microsoft_cape(
    data_dir: &Path,
    cape_id: &str,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    let body = json!({ "capeId": cape_id });
    let res = send_authorized_with_refresh(data_dir, "Equip Microsoft cape", on_log, |c, tok| {
        Ok(c.put("https://api.minecraftservices.com/minecraft/profile/capes/active")
            .header(ACCEPT, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .bearer_auth(tok)
            .json(&body))
    })
    .await?;

    let status = res.status();
    if status.is_success() {
        emit_log(on_log, "[auth/INFO] Плащ успешно установлен на аккаунте Microsoft!");
        Ok("Плащ успешно надет".to_string())
    } else {
        let body_text = res.text().await.unwrap_or_default();
        Err(format!("Ошибка установки плаща ({status}): {body_text}"))
    }
}

pub async fn unequip_microsoft_cape(data_dir: &Path, on_log: LogCb<'_>) -> Result<String, String> {
    let res = send_authorized_with_refresh(data_dir, "Unequip Microsoft cape", on_log, |c, tok| {
        Ok(c.delete("https://api.minecraftservices.com/minecraft/profile/capes/active")
            .header(ACCEPT, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .bearer_auth(tok))
    })
    .await?;

    let status = res.status();
    if status.is_success() {
        emit_log(on_log, "[auth/INFO] Плащ успешно снят с аккаунта Microsoft.");
        Ok("Плащ снят".to_string())
    } else {
        let body_text = res.text().await.unwrap_or_default();
        Err(format!("Ошибка снятия плаща ({status}): {body_text}"))
    }
}

async fn resolve_skin_png_bytes(skin_data: &str) -> Result<Vec<u8>, String> {
    let raw = skin_data.trim();
    let bytes = if raw.starts_with("http://") || raw.starts_with("https://") {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;
        let res = client
            .get(raw)
            .send()
            .await
            .map_err(|e| format!("Не удалось скачать скин: {e}"))?;
        if !res.status().is_success() {
            return Err(format!("Ошибка скачивания скина: HTTP {}", res.status()));
        }
        res.bytes().await.map_err(|e| format!("Ошибка чтения данных: {e}"))?.to_vec()
    } else if raw.starts_with("data:") {
        let b64 = raw.split_once(',').map(|(_, b)| b).unwrap_or(raw);
        base64::prelude::BASE64_STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("Некорректный base64: {e}"))?
    } else if Path::new(raw).exists() {
        std::fs::read(raw).map_err(|e| format!("Не удалось прочитать файл скина: {e}"))?
    } else {
        base64::prelude::BASE64_STANDARD
            .decode(raw)
            .map_err(|e| format!("Не удалось распознать формат скина: {e}"))?
    };

    if bytes.len() < 8 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("Файл скина должен быть валидным изображением в формате PNG".to_string());
    }
    if bytes.len() > 5 * 1024 * 1024 {
        return Err("Размер файла скина превышает 5 МБ".to_string());
    }
    Ok(bytes)
}

pub async fn upload_microsoft_skin(
    data_dir: &Path,
    skin_data: &str,
    variant: &str,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    let bytes = resolve_skin_png_bytes(skin_data).await?;
    let normalized_variant = if variant.trim().eq_ignore_ascii_case("slim") {
        "slim"
    } else {
        "classic"
    };

    let res = send_authorized_with_refresh(data_dir, "Загрузка скина в Microsoft", on_log, |c, tok| {
        let part = reqwest::multipart::Part::bytes(bytes.clone())
            .file_name("skin.png")
            .mime_str("image/png")
            .map_err(|e| format!("Multipart error: {e}"))?;
        let form = reqwest::multipart::Form::new()
            .text("variant", normalized_variant.to_string())
            .part("file", part);
        Ok(c.post("https://api.minecraftservices.com/minecraft/profile/skins")
            .header(ACCEPT, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .bearer_auth(tok)
            .multipart(form))
    })
    .await?;

    let status = res.status();
    if status.is_success() {
        emit_log(on_log, "[auth/INFO] Скин успешно сохранён в профиле Microsoft!");
        Ok("Скин успешно обновлён в аккаунте Microsoft".to_string())
    } else if status.as_u16() == 429 {
        Err("Слишком много запросов к Mojang API. Подождите 10–15 секунд и повторите.".to_string())
    } else {
        let body = res.text().await.unwrap_or_default();
        Err(format!("Ошибка Mojang API ({status}): {body}"))
    }
}

pub async fn fetch_ely_skin(username: &str, dest_path: &Path) -> Result<bool, String> {
    let client = reqwest::Client::new();
    let url = format!("https://skinsystem.ely.by/skins/{username}.png");
    let res = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if res.status().is_success() {
        let bytes = res.bytes().await.map_err(|e| e.to_string())?;
        if let Some(parent) = dest_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(dest_path, bytes).map_err(|e| e.to_string())?;
        return Ok(true);
    }
    Ok(false)
}

pub fn open_ely_login_in_browser() -> Result<(), String> {
    crate::util::open_url_in_os("https://account.ely.by/login")
}
