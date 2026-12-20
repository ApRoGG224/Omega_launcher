use crate::{ConsoleActions, ConsoleState, GeminiActions, GeminiState, I18n, MainWindow};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use omega_core::i18n::{tr, Lang};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::AbortHandle;

const SIGNUP_URL: &str = "https://accounts.google.com/signup";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "openid email https://www.googleapis.com/auth/generative-language.retriever https://www.googleapis.com/auth/cloud-platform";
const MAX_CLIENT_BYTES: usize = 16_384;

#[derive(Deserialize)]
struct DesktopConfig {
    installed: OAuthClient,
}

#[derive(Deserialize)]
struct OAuthClient {
    client_id: String,
    client_secret: String,
    project_id: String,
}

#[derive(Debug, PartialEq, Eq)]
enum OAuthConfigError {
    Missing,
    Unreadable,
    Invalid,
}

impl OAuthConfigError {
    fn message(self, lang: Lang) -> &'static str {
        match self {
            Self::Missing => tr(lang,
                "Вхід до Google для Gemini ще не налаштовано в цій збірці Omega. Спробуйте в оновленій версії лаунчера.",
                "Вход в Google для Gemini ещё не настроен в этой сборке Omega. Попробуйте в обновлённой версии лаунчера.",
                "Google sign-in for Gemini is not configured in this Omega build. Try an updated launcher.",
            ),
            Self::Unreadable => tr(lang,
                "Не вдалося прочитати налаштування входу до Google. Перевірте доступ до файлу та повторіть вхід.",
                "Не удалось прочитать настройки входа в Google. Проверьте доступ к файлу и повторите вход.",
                "Could not read the Google sign-in configuration. Check file access and try signing in again.",
            ),
            Self::Invalid => tr(lang,
                "Налаштування входу до Google пошкоджені або неповні. Оновіть конфігурацію та повторіть вхід.",
                "Настройки входа в Google повреждены или неполны. Обновите конфигурацию и повторите вход.",
                "The Google sign-in configuration is invalid or incomplete. Update it and try signing in again.",
            ),
        }
    }
}

impl OAuthClient {
    fn load(data_dir: &Path) -> Result<Self, OAuthConfigError> {
        let override_path = std::env::var_os("OMEGA_GEMINI_OAUTH_CLIENT_FILE").map(PathBuf::from);
        let path = override_path
            .clone()
            .unwrap_or_else(|| data_dir.join("gemini_oauth_client.json"));
        match std::fs::File::open(path) {
            Ok(file) => {
                use std::io::Read;
                let mut raw = Vec::new();
                file.take((MAX_CLIENT_BYTES + 1) as u64)
                    .read_to_end(&mut raw)
                    .map_err(|_| OAuthConfigError::Unreadable)?;
                Self::parse(&raw)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if override_path.is_some() {
                    return Err(OAuthConfigError::Unreadable);
                }
                let raw = option_env!("OMEGA_GEMINI_OAUTH_CLIENT_JSON")
                    .filter(|raw| !raw.trim().is_empty())
                    .ok_or(OAuthConfigError::Missing)?;
                Self::parse(raw.as_bytes())
            }
            Err(_) => Err(OAuthConfigError::Unreadable),
        }
    }

    fn parse(raw: &[u8]) -> Result<Self, OAuthConfigError> {
        if raw.len() > MAX_CLIENT_BYTES {
            return Err(OAuthConfigError::Invalid);
        }
        let config: DesktopConfig =
            serde_json::from_slice(raw).map_err(|_| OAuthConfigError::Invalid)?;
        let client = config.installed;
        if !client.client_id.ends_with(".apps.googleusercontent.com")
            || client.client_secret.trim().is_empty()
            || client.project_id.trim().is_empty()
        {
            return Err(OAuthConfigError::Invalid);
        }
        Ok(client)
    }

    fn entry(&self) -> Result<keyring::Entry, String> {
        keyring::Entry::new("Omega Launcher Gemini", &self.client_id)
            .map_err(|_| "The system credential store is unavailable.".into())
    }
}

fn open_google_page(url: &str) -> Result<(), ()> {
    #[cfg(target_os = "windows")]
    return std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn()
        .map(|_| ())
        .map_err(|_| ());
    #[cfg(not(target_os = "windows"))]
    omega_core::util::open_url_in_os(url).map_err(|_| ())
}

#[derive(Clone, Deserialize, Serialize)]
struct SavedAccount {
    sub: String,
    email: String,
    refresh_token: String,
    #[serde(default)]
    auto_send_v1: bool,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct GoogleUser {
    sub: String,
    email: String,
    email_verified: bool,
}

struct Session {
    account: SavedAccount,
    access: Option<(String, Instant)>,
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    login_task: Option<AbortHandle>,
    generation: u64,
}

#[derive(Clone, Default)]
pub struct GeminiAccount(Arc<Mutex<State>>, Arc<Mutex<()>>);

fn google_client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| "Could not create the Google connection.".into())
}

fn random_value() -> Result<String, String> {
    let mut value = [0; 32];
    getrandom::fill(&mut value).map_err(|_| "Could not secure the Google sign-in request.")?;
    Ok(URL_SAFE_NO_PAD.encode(value))
}

async fn receive_code(
    listener: TcpListener,
    redirect: &str,
    state: &str,
) -> Result<String, String> {
    loop {
        let (mut socket, _) = listener
            .accept()
            .await
            .map_err(|_| "Google sign-in listener closed.")?;
        let request = tokio::time::timeout(Duration::from_secs(2), async {
            let mut request = Vec::new();
            while request.len() < 8192 {
                request.push(socket.read_u8().await.ok()?);
                if request.ends_with(b"\r\n\r\n") {
                    return String::from_utf8(request).ok();
                }
            }
            None
        })
        .await
        .ok()
        .flatten();
        let Some(path) = request.as_deref().and_then(|text| {
            let mut parts = text.lines().next()?.split_whitespace();
            (parts.next()? == "GET").then(|| parts.next()).flatten()
        }) else {
            continue;
        };
        let Some(query) = path.strip_prefix("/oauth/callback?") else {
            continue;
        };
        let url = Url::parse(&format!("{redirect}?{query}"))
            .map_err(|_| "Invalid Google sign-in response.")?;
        let mut fields = url.query_pairs();
        if !fields.any(|(key, value)| key == "state" && value == state) {
            let _ = socket
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            continue;
        }
        let code = url
            .query_pairs()
            .find(|(key, _)| key == "code")
            .map(|(_, code)| code.into_owned());
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\nReturn to Omega Launcher to finish signing in.").await;
        return code
            .filter(|code| !code.is_empty())
            .ok_or_else(|| "Google sign-in was declined.".into());
    }
}

async fn exchange(
    client: &Client,
    config: &OAuthClient,
    fields: &[(&str, &str)],
) -> Result<Tokens, String> {
    let mut form = fields.to_vec();
    form.extend([
        ("client_id", config.client_id.as_str()),
        ("client_secret", config.client_secret.as_str()),
    ]);
    let response = client
        .post(TOKEN_URL)
        .form(&form)
        .send()
        .await
        .map_err(|_| "Could not reach Google sign-in.")?;
    if !response.status().is_success() {
        if response.status() == StatusCode::BAD_REQUEST
            || response.status() == StatusCode::UNAUTHORIZED
        {
            return Err(
                "Google rejected the authorization. Sign in again from Gemini settings.".into(),
            );
        }
        return Err(format!(
            "Google sign-in returned HTTP {}.",
            response.status().as_u16()
        ));
    }
    response
        .json()
        .await
        .map_err(|_| "Invalid Google token response.".into())
}

impl Session {
    fn set_token(&mut self, tokens: Tokens) {
        let expires = Duration::from_secs(tokens.expires_in.min(3600).saturating_sub(60));
        self.access = Some((tokens.access_token, Instant::now() + expires));
    }
}

async fn sign_in(config: &OAuthClient) -> Result<Session, String> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "Could not open the local Google sign-in listener.")?;
    let address = listener
        .local_addr()
        .map_err(|_| "Could not read the sign-in address.")?;
    let redirect = format!("http://{address}/oauth/callback");
    let state = random_value()?;
    let verifier = random_value()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut browser =
        Url::parse("https://accounts.google.com/o/oauth2/v2/auth").expect("Google URL");
    browser.query_pairs_mut().extend_pairs([
        ("client_id", config.client_id.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("access_type", "offline"),
        ("prompt", "consent select_account"),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    open_google_page(browser.as_str()).map_err(|_| "Could not open the browser.")?;
    let code = tokio::time::timeout(
        Duration::from_secs(180),
        receive_code(listener, &redirect, &state),
    )
    .await
    .map_err(|_| "Google sign-in timed out.")??;
    let client = google_client()?;
    let mut tokens = exchange(
        &client,
        config,
        &[
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect),
            ("code", &code),
            ("code_verifier", &verifier),
        ],
    )
    .await?;
    let user: GoogleUser = client
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(&tokens.access_token)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|_| "Could not get the signed-in Google account.")?
        .json()
        .await
        .map_err(|_| "Invalid Google account response.")?;
    if user.sub.is_empty() || user.email.is_empty() || !user.email_verified {
        return Err("The Google account email must be verified.".into());
    }
    let refresh_token = tokens
        .refresh_token
        .take()
        .filter(|token| !token.is_empty())
        .ok_or("Google did not grant persistent access. Sign in again and allow access.")?;
    let mut session = Session {
        account: SavedAccount {
            sub: user.sub,
            email: user.email,
            refresh_token,
            auto_send_v1: false,
        },
        access: None,
    };
    session.set_token(tokens);
    Ok(session)
}

fn load_session(config: &OAuthClient) -> Result<Option<Session>, String> {
    match config.entry()?.get_password() {
        Ok(value) => serde_json::from_str(&value)
            .map(|account| {
                Some(Session {
                    account,
                    access: None,
                })
            })
            .map_err(|_| "Stored Google session could not be read. Sign in again.".into()),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err("The system credential store is unavailable.".into()),
    }
}

fn save_session(config: &OAuthClient, account: &SavedAccount) -> Result<(), String> {
    let value =
        serde_json::to_string(account).map_err(|_| "Could not encode the Google session.")?;
    config
        .entry()?
        .set_password(&value)
        .map_err(|_| "Could not save the Google session.".into())
}

impl GeminiAccount {
    pub fn expire_access_token(&self, rejected_token: &str) {
        let mut state = self.0.lock().unwrap();
        if let Some(session) = state.session.as_mut() {
            if session
                .access
                .as_ref()
                .is_some_and(|(token, _)| token == rejected_token)
            {
                session.access = None;
            }
        }
    }

    pub async fn credentials(&self, data_dir: &Path) -> Result<(String, String), String> {
        let config = OAuthClient::load(data_dir)
            .map_err(|error| error.message(crate::state::active_lang(data_dir)))?;
        let (account, generation) = {
            let state = self.0.lock().unwrap();
            let session = state.session.as_ref().ok_or("Sign in to Google first.")?;
            if let Some((token, until)) = &session.access {
                if *until > Instant::now() {
                    return Ok((token.clone(), config.project_id));
                }
            }
            (session.account.clone(), state.generation)
        };
        let mut tokens = exchange(
            &google_client()?,
            &config,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &account.refresh_token),
            ],
        )
        .await?;
        let token = tokens.access_token.clone();
        let storage = self.clone();
        let project = config.project_id.clone();
        tokio::task::spawn_blocking(move || {
            let _store_guard = storage.1.lock().unwrap();
            let updated = {
                let mut state = storage.0.lock().unwrap();
                if state.generation != generation {
                    return Err("The Google account changed.".into());
                }
                let session = state.session.as_mut().ok_or("Sign in to Google first.")?;
                let rotated = tokens.refresh_token.take().map(|refresh| {
                    session.account.refresh_token = refresh;
                    session.account.clone()
                });
                session.set_token(tokens);
                rotated
            };
            if let Some(updated) = updated {
                save_session(&config, &updated)?;
            }
            Ok((token, project))
        })
        .await
        .map_err(|_| "Could not refresh the Google session.")?
    }
}

pub fn wire(ui: &MainWindow, data_dir: &Path) -> GeminiAccount {
    let account = GeminiAccount::default();
    let actions = ui.global::<GeminiActions>();
    {
        let dir = data_dir.to_owned();
        let account = account.clone();
        let ui = ui.as_weak();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                OAuthClient::load(&dir).map(|config| load_session(&config))
            })
            .await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(win) = ui.upgrade() else { return };
                let mut state = account.0.lock().unwrap();
                if state.generation != 0 {
                    return;
                }
                if let Ok(Ok(result)) = result {
                    match result {
                        Ok(session) => {
                            state.session = session;
                            if let Some(session) = &state.session {
                                let status = win.global::<GeminiState>();
                                status.set_email(session.account.email.as_str().into());
                                status.set_auto_send(session.account.auto_send_v1);
                            }
                        }
                        Err(error) => win.global::<GeminiState>().set_error(error.into()),
                    }
                }
            });
        });
    }
    {
        let dir = data_dir.to_owned();
        let account = account.clone();
        let ui = ui.as_weak();
        actions.on_sign_in(move || {
            let Some(win) = ui.upgrade() else { return };
            let mut state = account.0.lock().unwrap();
            if state.login_task.is_some()
                || state.session.is_some()
                || win.global::<GeminiState>().get_busy()
            {
                return;
            }
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            win.global::<GeminiState>().set_busy(true);
            win.global::<GeminiState>().set_error("".into());
            let ui = win.as_weak();
            let dir = dir.clone();
            let lang = Lang::from_code(win.global::<I18n>().get_lang_code().as_str());
            let worker = account.clone();
            state.login_task = Some(
                tokio::spawn(async move {
                    let result = async {
                        let config =
                            OAuthClient::load(&dir).map_err(|error| error.message(lang))?;
                        let session = sign_in(&config).await?;
                        let storage = worker.clone();
                        tokio::task::spawn_blocking(move || {
                            let _store_guard = storage.1.lock().unwrap();
                            if storage.0.lock().unwrap().generation != generation {
                                return Err("Google sign-in was cancelled.".to_owned());
                            }
                            let email = session.account.email.clone();
                            let persisted = save_session(&config, &session.account).is_ok();
                            let mut state = storage.0.lock().unwrap();
                            if state.generation != generation {
                                return Err("Google sign-in was cancelled.".to_owned());
                            }
                            state.session = Some(session);
                            Ok((email, persisted))
                        })
                        .await
                        .map_err(|_| "Could not save the Google session.")?
                    }
                    .await;
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(win) = ui.upgrade() else { return };
                        let mut state = worker.0.lock().unwrap();
                        if state.generation != generation {
                            return;
                        }
                        state.login_task = None;
                        let status = win.global::<GeminiState>();
                        status.set_busy(false);
                        match result {
                            Ok((email, persisted)) => {
                                status.set_email(email.into());
                                status.set_session_only(!persisted);
                            }
                            Err(error) => status.set_error(error.into()),
                        }
                    });
                })
                .abort_handle(),
            );
        });
    }
    {
        let ui = ui.as_weak();
        actions.on_sign_up(move || {
            if let Some(win) = ui.upgrade() {
                let lang = Lang::from_code(win.global::<I18n>().get_lang_code().as_str());
                let error = if open_google_page(SIGNUP_URL).is_ok() {
                    ""
                } else {
                    tr(
                        lang,
                        "Не вдалося відкрити браузер.",
                        "Не удалось открыть браузер.",
                        "Could not open the browser.",
                    )
                };
                win.global::<GeminiState>().set_error(error.into());
            }
        });
    }
    {
        let ui = ui.as_weak();
        let account = account.clone();
        let dir = data_dir.to_owned();
        actions.on_sign_out(move || {
            let Some(win) = ui.upgrade() else { return };
            let mut state = account.0.lock().unwrap();
            if let Some(task) = state.login_task.take() {
                task.abort();
            } else if win.global::<GeminiState>().get_busy() {
                return;
            }
            state.generation = state.generation.wrapping_add(1);
            state.session = None;
            win.global::<ConsoleActions>().invoke_cancel_crash_cloud();
            win.global::<ConsoleState>().set_cloud_advice("".into());
            let status = win.global::<GeminiState>();
            status.set_email("".into());
            status.set_session_only(false);
            status.set_auto_send(false);
            status.set_error("".into());
            status.set_busy(true);
            let ui = win.as_weak();
            let dir = dir.clone();
            let storage = account.clone();
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    let _store_guard = storage.1.lock().unwrap();
                    let config = OAuthClient::load(&dir)
                        .map_err(|error| error.message(crate::state::active_lang(&dir)))?;
                    match config.entry()?.delete_credential() {
                        Ok(()) | Err(keyring::Error::NoEntry) => Ok::<(), String>(()),
                        Err(_) => Err("Could not remove the saved Google session.".into()),
                    }
                })
                .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui.upgrade() {
                        let status = win.global::<GeminiState>();
                        status.set_busy(false);
                        if let Ok(Err(error)) = result {
                            status.set_error(error.into());
                        }
                    }
                });
            });
        });
    }
    {
        let ui = ui.as_weak();
        let storage = account.clone();
        let dir = data_dir.to_owned();
        actions.on_set_auto_send(move |enabled| {
            let Some(win) = ui.upgrade() else { return };
            let generation = {
                let mut state = storage.0.lock().unwrap();
                let Some(session) = state.session.as_mut() else {
                    return;
                };
                session.account.auto_send_v1 = enabled;
                state.generation
            };
            win.global::<GeminiState>().set_auto_send(enabled);
            if win.global::<GeminiState>().get_session_only() {
                return;
            }
            let ui = win.as_weak();
            let storage = storage.clone();
            let dir = dir.clone();
            tokio::spawn(async move {
                let worker = storage.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let _store_guard = worker.1.lock().unwrap();
                    let snapshot = {
                        let state = worker.0.lock().unwrap();
                        if state.generation != generation {
                            return Ok(());
                        }
                        state
                            .session
                            .as_ref()
                            .map(|session| session.account.clone())
                    };
                    if let Some(snapshot) = snapshot {
                        let config = OAuthClient::load(&dir)
                            .map_err(|error| error.message(crate::state::active_lang(&dir)))?;
                        save_session(&config, &snapshot)?;
                    }
                    Ok::<(), String>(())
                })
                .await;
                if let Ok(Err(error)) = result {
                    let _ = slint::invoke_from_event_loop(move || {
                        if storage.0.lock().unwrap().generation == generation {
                            if let Some(win) = ui.upgrade() {
                                win.global::<GeminiState>().set_error(error.into());
                            }
                        }
                    });
                }
            });
        });
    }
    account
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_configuration_requires_credentials_and_respects_the_size_limit() {
        let valid = br#"{"installed":{"client_id":"desktop.apps.googleusercontent.com","client_secret":"public-desktop-client","project_id":"omega-test"}}"#;
        let client = OAuthClient::parse(valid).unwrap();
        assert_eq!(client.project_id, "omega-test");
        assert_eq!(
            OAuthClient::parse(b"{}").err(),
            Some(OAuthConfigError::Invalid)
        );
        let mut oversized = valid.to_vec();
        oversized.resize(MAX_CLIENT_BYTES + 1, b' ');
        assert_eq!(
            OAuthClient::parse(&oversized).err(),
            Some(OAuthConfigError::Invalid)
        );
    }

    #[tokio::test]
    async fn callback_rejects_a_different_state_before_accepting_the_code() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let redirect = format!("http://{address}/oauth/callback");
        let browser = async {
            for (state, want_status) in [("other", "400"), ("current", "200")] {
                let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
                let request = format!("GET /oauth/callback?state={state}&code=test HTTP/1.1\r\nHost: {address}\r\n\r\n");
                socket.write_all(request.as_bytes()).await.unwrap();
                let mut response = String::new();
                socket.read_to_string(&mut response).await.unwrap();
                assert!(response.starts_with(&format!("HTTP/1.1 {want_status}")));
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(receive_code(listener, &redirect, "current"), browser)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), "test");
    }
}
