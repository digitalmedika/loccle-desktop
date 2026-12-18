use std::{
    fs,
    io::Write,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(180);
const JWT_CACHE_TTL: Duration = Duration::from_secs(12 * 60);
const EXCHANGE_ERROR: &str = "Appwrite could not create a session. Try again or skip.";
const KEYRING_SERVICE: &str = "loccle-desktop";
pub(crate) const USER_AGENT: &str = concat!("LoccleDesktop/", env!("CARGO_PKG_VERSION"));

#[derive(Clone)]
pub struct Config {
    endpoint: Url,
    project: String,
    provider: String,
}

impl Config {
    pub fn load() -> Result<Self, &'static str> {
        Self::from_values(crate::provider::environment_values()?)
    }

    fn from_values(mut get: impl FnMut(&str) -> Option<String>) -> Result<Self, &'static str> {
        let mut read = |key: &str, default: &str| {
            get(key)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| default.into())
        };
        let endpoint = read("APPWRITE_ENDPOINT", "https://sgp.cloud.appwrite.io/v1");
        let project = read("APPWRITE_PROJECT_ID", "6b232f8c00225a472403");
        let project = project.trim();
        if !valid_id(project) {
            return Err("Check APPWRITE_PROJECT_ID in .env.");
        }
        let mut endpoint = Url::parse(endpoint.trim()).map_err(|_| "Invalid APPWRITE_ENDPOINT.")?;
        let loopback = matches!(
            endpoint.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]")
        );
        if !(endpoint.scheme() == "https" || (endpoint.scheme() == "http" && loopback))
            || !endpoint.has_host()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !(endpoint.path().ends_with("/v1") || endpoint.path().ends_with("/v1/"))
        {
            return Err(
                "APPWRITE_ENDPOINT must be an HTTPS API URL ending in /v1 (HTTP only on loopback).",
            );
        }
        endpoint
            .path_segments_mut()
            .expect("HTTP URL")
            .pop_if_empty();
        let provider = read("APPWRITE_OAUTH_PROVIDER", "google");
        let provider = provider.trim();
        if !valid_id(provider) {
            return Err("Check APPWRITE_OAUTH_PROVIDER in .env.");
        }
        Ok(Self {
            endpoint,
            project: project.into(),
            provider: provider.into(),
        })
    }

    fn api_url(&self, path: &[&str]) -> Url {
        let mut url = self.endpoint.clone();
        url.path_segments_mut().expect("HTTP URL").extend(path);
        url
    }

    fn browser_url(&self, callback: &Url) -> Url {
        let mut success = callback.clone();
        success.path_segments_mut().unwrap().push("success");
        let mut failure = callback.clone();
        failure.path_segments_mut().unwrap().push("failure");
        let mut url = self.api_url(&["account", "tokens", "oauth2", &self.provider]);
        url.query_pairs_mut()
            .append_pair("project", &self.project)
            .append_pair("success", success.as_str())
            .append_pair("failure", failure.as_str());
        url
    }
}

fn valid_id(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Clone)]
struct CachedJwt {
    token: String,
    expires_at: Instant,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    #[serde(rename = "$id")]
    _id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(skip)]
    cookie: Option<reqwest::header::HeaderValue>,
    #[serde(skip)]
    jwt_cache: Arc<Mutex<Option<CachedJwt>>>,
}

#[derive(Deserialize)]
struct JwtResponse {
    jwt: String,
}

#[derive(Deserialize)]
struct AccountResponse {
    #[serde(rename = "$id")]
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionValidationError {
    Expired,
    Network(String),
}

#[derive(Serialize, Deserialize)]
struct StoredSession {
    endpoint: String,
    project: String,
    id: String,
    user_id: String,
    user_name: String,
    cookie: String,
}

fn keyring_account(config: &Config) -> String {
    format!("appwrite-session:{}", config.project)
}

fn fallback_session_path() -> Option<PathBuf> {
    crate::storage::default_data_dir()
        .ok()
        .map(|dir| dir.join("session.json"))
}

fn write_fallback_session(path: &Path, json: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Invalid session path"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    temp.write_all(json.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn parse_stored_session(config: &Config, json: &str) -> Option<Session> {
    let stored: StoredSession = serde_json::from_str(json).ok()?;
    if stored.endpoint != config.endpoint.as_str()
        || stored.project != config.project
        || stored.cookie.trim().is_empty()
    {
        return None;
    }
    let mut cookie = reqwest::header::HeaderValue::from_str(&stored.cookie).ok()?;
    cookie.set_sensitive(true);
    Some(Session {
        _id: stored.id,
        user_id: stored.user_id,
        user_name: stored.user_name,
        cookie: Some(cookie),
        jwt_cache: Arc::new(Mutex::new(None)),
    })
}

fn keyring_set(account: String, secret: String) -> bool {
    std::thread::spawn(move || {
        keyring::Entry::new(KEYRING_SERVICE, &account)
            .and_then(|entry| entry.set_password(&secret))
            .is_ok()
    })
    .join()
    .unwrap_or(false)
}

fn keyring_get(account: String) -> Option<String> {
    std::thread::spawn(move || {
        keyring::Entry::new(KEYRING_SERVICE, &account)
            .and_then(|entry| entry.get_password())
            .ok()
    })
    .join()
    .ok()
    .flatten()
}

fn keyring_delete(account: String) {
    let _ = std::thread::spawn(move || {
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &account) {
            let _ = entry.delete_credential();
        }
    })
    .join();
}

pub fn save_session(config: &Config, session: &Session) {
    let Some(cookie) = session
        .cookie
        .as_ref()
        .and_then(|c| c.to_str().ok())
        .filter(|s| !s.trim().is_empty())
    else {
        return;
    };
    let stored = StoredSession {
        endpoint: config.endpoint.as_str().to_owned(),
        project: config.project.clone(),
        id: session._id.clone(),
        user_id: session.user_id.clone(),
        user_name: session.user_name.clone(),
        cookie: cookie.to_owned(),
    };
    let Ok(json) = serde_json::to_string(&stored) else {
        return;
    };

    if keyring_set(keyring_account(config), json.clone()) {
        if let Some(path) = fallback_session_path() {
            let _ = fs::remove_file(path);
        }
        return;
    }

    if let Some(path) = fallback_session_path() {
        let _ = write_fallback_session(&path, &json);
    }
}

pub fn load_stored_session(config: &Config) -> Option<Session> {
    if let Some(json) = keyring_get(keyring_account(config))
        && let Some(session) = parse_stored_session(config, &json)
    {
        return Some(session);
    }

    let path = fallback_session_path()?;
    let json = fs::read_to_string(path).ok()?;
    parse_stored_session(config, &json)
}

pub fn clear_stored_session(config: &Config) {
    keyring_delete(keyring_account(config));
    if let Some(path) = fallback_session_path() {
        let _ = fs::remove_file(path);
    }
}

impl Session {
    pub fn display_name(&self) -> &str {
        let trimmed = self.user_name.trim();
        if !trimmed.is_empty() {
            trimmed
        } else if !self.user_id.trim().is_empty() {
            self.user_id.trim()
        } else {
            "Loccle account"
        }
    }

    pub fn invalidate_jwt(&self) {
        if let Ok(mut guard) = self.jwt_cache.lock() {
            *guard = None;
        }
    }

    pub async fn validate(&self, config: &Config) -> Result<Session, SessionValidationError> {
        let Some(cookie) = self.cookie.clone() else {
            return Err(SessionValidationError::Expired);
        };
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| SessionValidationError::Network(e.to_string()))?;

        let mut last_err = None;
        let mut response = None;
        for attempt in 0..2u64 {
            match client
                .get(config.api_url(&["account"]))
                .header("X-Appwrite-Project", &config.project)
                .header(reqwest::header::COOKIE, cookie.clone())
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .await
            {
                Ok(resp) => {
                    response = Some(resp);
                    break;
                }
                Err(err) => {
                    last_err = Some(err);
                    if attempt == 0 {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                }
            }
        }
        let response = response.ok_or_else(|| {
            SessionValidationError::Network(
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "Could not reach Appwrite.".into()),
            )
        })?;

        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SessionValidationError::Expired);
        }
        if !response.status().is_success() {
            return Err(SessionValidationError::Network(format!(
                "Appwrite returned HTTP {}",
                response.status()
            )));
        }
        let account: AccountResponse = response
            .json()
            .await
            .map_err(|e| SessionValidationError::Network(e.to_string()))?;

        let mut updated = self.clone();
        if !account.id.trim().is_empty() {
            updated.user_id = account.id;
        }
        if !account.name.trim().is_empty() {
            updated.user_name = account.name;
        }
        Ok(updated)
    }

    pub async fn create_jwt(&self, config: &Config) -> Result<String, String> {
        if let Ok(guard) = self.jwt_cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.expires_at > Instant::now() + Duration::from_secs(30)
        {
            return Ok(cached.token.clone());
        }

        let Some(cookie) = self.cookie.clone() else {
            return Err("Appwrite session cookie is unavailable. Sign in again.".into());
        };

        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| "Could not initialize HTTP client for Appwrite JWT.".to_owned())?;

        let mut last_err = None;
        let mut response = None;
        for attempt in 0..3u64 {
            match client
                .post(config.api_url(&["account", "jwt"]))
                .header("X-Appwrite-Project", &config.project)
                .header(reqwest::header::COOKIE, cookie.clone())
                .header(reqwest::header::ACCEPT, "application/json")
                .json(&serde_json::json!({}))
                .send()
                .await
            {
                Ok(resp) => {
                    response = Some(resp);
                    break;
                }
                Err(err) => {
                    last_err = Some(err);
                    if attempt < 2 {
                        tokio::time::sleep(Duration::from_millis(300 * (attempt + 1))).await;
                    }
                }
            }
        }
        let response = response.ok_or_else(|| match last_err {
            Some(err) => format!("Could not reach Appwrite to create an auth token ({err})."),
            None => "Could not reach Appwrite to create an auth token.".to_owned(),
        })?;

        if !response.status().is_success() {
            let status = response.status();
            let err_kind = response
                .json::<AppwriteError>()
                .await
                .ok()
                .map(|e| e.kind)
                .unwrap_or_default();
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err("Your Appwrite session has expired. Please sign in again.".into());
            }
            return Err(format!(
                "Appwrite rejected JWT request (HTTP {status}{}).",
                if err_kind.is_empty() {
                    String::new()
                } else {
                    format!(", {err_kind}")
                }
            ));
        }

        let payload: JwtResponse = response
            .json()
            .await
            .map_err(|_| "Appwrite returned an unreadable JWT response.".to_owned())?;
        if payload.jwt.trim().is_empty() {
            return Err("Appwrite returned an empty JWT.".into());
        }

        if let Ok(mut guard) = self.jwt_cache.lock() {
            *guard = Some(CachedJwt {
                token: payload.jwt.clone(),
                expires_at: Instant::now() + JWT_CACHE_TTL,
            });
        }
        Ok(payload.jwt)
    }

    pub async fn logout(&self, config: &Config) {
        self.invalidate_jwt();
        let Some(cookie) = self.cookie.clone() else {
            return;
        };
        let Ok(client) = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .user_agent(USER_AGENT)
            .build()
        else {
            return;
        };
        let _ = client
            .delete(config.api_url(&["account", "sessions", "current"]))
            .header("X-Appwrite-Project", &config.project)
            .header(reqwest::header::COOKIE, cookie)
            .send()
            .await;
    }
}

pub fn start(
    config: Config,
    cancel: CancellationToken,
) -> oneshot::Receiver<Result<Session, &'static str>> {
    let (sender, receiver) = oneshot::channel();
    let _ = std::thread::Builder::new()
        .name("appwrite-login".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "Could not start Appwrite sign-in.")
                .and_then(|runtime| {
                    runtime.block_on(async {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => Err("Sign-in was canceled."),
                            result = timeout(LOGIN_TIMEOUT, sign_in(&config)) => {
                                result.unwrap_or(Err("Sign-in timed out. Try again or skip."))
                            }
                        }
                    })
                });
            let _ = sender.send(result);
        });
    receiver
}

async fn sign_in(config: &Config) -> Result<Session, &'static str> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "Could not start the local sign-in callback.")?;
    let addr = listener
        .local_addr()
        .map_err(|_| "Could not read the local callback address.")?;
    // Keep the nonce in the path: older Appwrite releases can replace redirect query parameters.
    let callback = Url::parse(&format!("http://{addr}/oauth/{}", Uuid::new_v4())).unwrap();
    open::that_detached(config.browser_url(&callback).as_str())
        .map_err(|_| "Could not open your default browser.")?;

    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| "Could not receive the sign-in callback.")?;
        let Ok(Some(target)) = timeout(Duration::from_secs(2), read_target(&mut stream)).await
        else {
            continue;
        };
        if let Some(credentials) = parse_callback(&target, &callback) {
            let session = match credentials {
                Ok(token) => exchange(config, &token).await,
                Err(error) => Err(error),
            };
            let body = callback_page(session.as_ref().err().copied());
            let _ = timeout(Duration::from_secs(1), reply(&mut stream, "200 OK", &body)).await;
            return session;
        }
        let _ = timeout(
            Duration::from_secs(1),
            reply(&mut stream, "404 Not Found", "Not found."),
        )
        .await;
    }
}

// Only Loccle's fixed messages are rendered. Never include Appwrite's raw message,
// the redirect query, or session credentials in this page.
fn callback_page(error: Option<&'static str>) -> String {
    let (title, text) = match error {
        Some(error) => ("Sign-in did not complete", error),
        None => (
            "Sign-in complete",
            "You can close this tab and return to Loccle.",
        ),
    };
    // Remove credentials and the nonce from the visible URL.
    format!(
        "<!doctype html><meta charset=utf-8><title>Loccle — {title}</title><script>history.replaceState(null,'','/');</script><h1>{title}</h1><p>{text}</p>"
    )
}

async fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut buf = [0; 8192];
    let mut len = 0;
    while len < buf.len() {
        let n = stream.read(&mut buf[len..]).await.ok()?;
        if n == 0 {
            return None;
        }
        len += n;
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut request = httparse::Request::new(&mut headers);
        if request.parse(&buf[..len]).ok()?.is_complete() {
            return (request.method == Some("GET"))
                .then(|| request.path.map(str::to_owned))
                .flatten();
        }
    }
    None
}

async fn reply(stream: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    stream.write_all(response.as_bytes()).await
}

struct Token {
    id: String,
    secret: String,
    legacy: bool,
}

#[derive(Deserialize)]
struct AppwriteError {
    #[serde(rename = "type")]
    kind: String,
}

fn appwrite_error_message(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "user_oauth2_provider_error" | "user_oauth2_provider_failure" => {
            "The OAuth provider canceled or rejected sign-in. If you didn't cancel, check the provider credentials and Appwrite callback URI in the provider console."
        }
        "project_provider_disabled" => {
            "Enable and configure this OAuth provider in Appwrite Auth settings."
        }
        "user_oauth2_state_invalid" => {
            "Appwrite could not verify the OAuth attempt. Start a new login in the same browser without blocking Appwrite cookies."
        }
        "user_already_exists" => "This account conflicts with an existing Appwrite account.",
        "user_blocked" => "This account is blocked in Appwrite.",
        "user_more_factors_required" => {
            "Appwrite requires an additional sign-in factor that Loccle does not support yet."
        }
        "user_invalid_token" => {
            "Appwrite rejected the sign-in token. Start a new login from Loccle."
        }
        "general_unknown_origin"
        | "project_invalid_success_url"
        | "project_invalid_failure_url" => {
            "Register 127.0.0.1 as a Web platform in your Appwrite project."
        }
        "project_not_found" => "Check the Appwrite endpoint and project ID in .env.",
        _ => return None,
    })
}

fn parse_callback(target: &str, callback: &Url) -> Option<Result<Token, &'static str>> {
    const INVALID_CALLBACK: &str =
        "Appwrite returned an incomplete or invalid sign-in token. Start a new login from Loccle.";
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match path.strip_prefix(callback.path())? {
        "/failure" => {
            let error = url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "error")
                .and_then(|(_, value)| serde_json::from_str::<AppwriteError>(&value).ok())
                .and_then(|error| appwrite_error_message(&error.kind));
            return Some(Err(error.unwrap_or(
                "Appwrite did not complete OAuth sign-in. Return to Loccle to try again or skip.",
            )));
        }
        "/success" => {}
        _ => return None,
    }
    let mut token_id = None;
    let mut user_id = None;
    let mut secret = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let slot = match key.as_ref() {
            "tokenId" => &mut token_id,
            "userId" => &mut user_id,
            "secret" => &mut secret,
            _ => continue,
        };
        if slot.replace(value.into_owned()).is_some() {
            return Some(Err(INVALID_CALLBACK));
        }
    }
    let legacy = token_id.is_none();
    match (
        token_id.or(user_id).filter(|id| valid_id(id)),
        secret.filter(|secret| !secret.is_empty()),
    ) {
        (Some(id), Some(secret)) => Some(Ok(Token { id, secret, legacy })),
        _ => Some(Err(INVALID_CALLBACK)),
    }
}

async fn exchange(config: &Config, token: &Token) -> Result<Session, &'static str> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|_| EXCHANGE_ERROR)?;
    let mut payload = serde_json::json!({ "secret": token.secret });
    payload[if token.legacy { "userId" } else { "tokenId" }] = token.id.clone().into();
    let response = client
        .post(config.api_url(&["account", "sessions", "token"]))
        .header("X-Appwrite-Project", &config.project)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&payload)
        .send()
        .await
        .map_err(|_| "Could not reach Appwrite to create a session. Check your connection and APPWRITE_ENDPOINT.")?;
    if response.status() != reqwest::StatusCode::CREATED {
        let status = response.status();
        let error = response.json::<AppwriteError>().await.ok();
        return Err(error
            .and_then(|error| appwrite_error_message(&error.kind))
            .unwrap_or(match status {
                reqwest::StatusCode::TOO_MANY_REQUESTS => {
                    "Appwrite received too many sign-in attempts. Wait before trying again."
                }
                reqwest::StatusCode::NOT_FOUND => {
                    "Appwrite's session endpoint was not found. Check APPWRITE_ENDPOINT and APPWRITE_PROJECT_ID."
                }
                _ => EXCHANGE_ERROR,
            }));
    }
    // Appwrite issues the credential as a cookie for clients without an API key.
    let name = format!("a_session_{}=", config.project);
    let cookie = response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .filter_map(|header| header.split(';').next())
        .find(|pair| {
            pair.strip_prefix(&name)
                .is_some_and(|value| !value.is_empty())
        })
        .and_then(|pair| reqwest::header::HeaderValue::from_str(pair).ok())
        .map(|mut cookie| {
            cookie.set_sensitive(true);
            cookie
        });
    let mut session: Session = response
        .json()
        .await
        .map_err(|_| "Appwrite returned an unreadable session response.")?;
    session.cookie = cookie;
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(endpoint: &str) -> Result<Config, &'static str> {
        Config::from_values(|key| match key {
            "APPWRITE_ENDPOINT" => Some(endpoint.into()),
            "APPWRITE_PROJECT_ID" => Some("test-project".into()),
            _ => None,
        })
    }

    #[test]
    fn uses_built_in_defaults_for_missing_or_blank_values() {
        for value in [None, Some(""), Some(" \t ")] {
            let config = Config::from_values(|_| value.map(str::to_owned)).unwrap();
            assert_eq!(config.endpoint.as_str(), "https://sgp.cloud.appwrite.io/v1");
            assert_eq!(config.project, "6b232f8c00225a472403");
            assert_eq!(config.provider, "google");
        }
    }

    #[test]
    fn applies_overrides_per_setting() {
        let config = Config::from_values(|key| match key {
            "APPWRITE_ENDPOINT" => Some(" https://example.com/v1/ ".into()),
            "APPWRITE_PROJECT_ID" => Some(" ".into()),
            "APPWRITE_OAUTH_PROVIDER" => Some(" github ".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(config.endpoint.as_str(), "https://example.com/v1");
        assert_eq!(config.project, "6b232f8c00225a472403");
        assert_eq!(config.provider, "github");
    }

    #[test]
    fn browser_url_targets_appwrite_with_loopback_redirects() {
        let config = config("https://example.com/v1/").unwrap();
        let callback = Url::parse("http://127.0.0.1:32100/oauth/nonce").unwrap();
        let url = config.browser_url(&callback);
        assert_eq!(url.path(), "/v1/account/tokens/oauth2/google");
        assert_eq!(
            url.query_pairs().collect::<Vec<_>>(),
            [
                ("project".into(), "test-project".into()),
                (
                    "success".into(),
                    "http://127.0.0.1:32100/oauth/nonce/success".into()
                ),
                (
                    "failure".into(),
                    "http://127.0.0.1:32100/oauth/nonce/failure".into()
                ),
            ]
        );
    }

    #[test]
    fn rejects_insecure_remote_endpoint() {
        assert!(config("http://example.com/v1").is_err());
        assert!(config("https://example.com/v1?secret=abc").is_err());
        assert!(config("http://127.0.0.1:8080/v1").is_ok());
    }

    #[test]
    fn parses_only_callbacks_for_the_current_attempt() {
        let callback = Url::parse("http://127.0.0.1:32100/oauth/nonce").unwrap();
        assert!(parse_callback("/oauth/other/success?tokenId=id&secret=s", &callback).is_none());
        assert!(
            parse_callback(
                "/oauth/nonce/success?tokenId=id&secret=a&secret=b",
                &callback
            )
            .unwrap()
            .is_err()
        );
        assert!(
            parse_callback("/oauth/nonce/success?tokenId=id", &callback)
                .unwrap()
                .is_err()
        );
        assert!(
            parse_callback("/oauth/nonce/failure", &callback)
                .unwrap()
                .is_err()
        );
        let token = parse_callback(
            "/oauth/nonce/success?tokenId=id&userId=user&secret=a%2Bb",
            &callback,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (token.id.as_str(), token.secret.as_str(), token.legacy),
            ("id", "a+b", false)
        );
        let token = parse_callback("/oauth/nonce/success?userId=user&secret=s", &callback)
            .unwrap()
            .unwrap();
        assert_eq!((token.id.as_str(), token.legacy), ("user", true));
    }

    #[test]
    fn reports_oauth_failure_without_rendering_remote_message() {
        let callback = Url::parse("http://127.0.0.1:32100/oauth/nonce").unwrap();
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair(
                "error",
                r#"{"type":"user_oauth2_provider_failure","message":"<script>remote-secret</script>"}"#,
            )
            .finish();
        let Some(Err(error)) = parse_callback(&format!("/oauth/nonce/failure?{query}"), &callback)
        else {
            panic!("expected an OAuth failure");
        };
        let page = callback_page(Some(error));
        assert!(page.contains("check the provider credentials and Appwrite callback URI"));
        assert!(page.contains("history.replaceState"));
        assert!(!page.contains("remote-secret"));
    }

    #[test]
    fn reports_appwrite_session_rejection() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let config = config(&format!("http://{}/v1", listener.local_addr().unwrap())).unwrap();
            let mock = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                assert_eq!(read_target(&mut stream).await, None); // Session exchange uses POST.
                let body = r#"{"type":"user_invalid_token","message":"remote-secret"}"#;
                stream.write_all(format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                ).as_bytes()).await.unwrap();
            });
            let result = exchange(&config, &Token {
                id: "token-id".into(),
                secret: "one-time-secret".into(),
                legacy: false,
            }).await;
            mock.await.unwrap();
            assert_eq!(result.err(), Some("Appwrite rejected the sign-in token. Start a new login from Loccle."));
        });
    }

    #[test]
    fn exchanges_callback_token_for_an_appwrite_session() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let config = config(&format!("http://{}/v1", listener.local_addr().unwrap())).unwrap();
            let mock = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    assert!(stream.read_buf(&mut request).await.unwrap() > 0);
                    if request.ends_with(br#"{"secret":"one-time-secret","tokenId":"token-id"}"#) {
                        break;
                    }
                }
                let request = std::str::from_utf8(&request).unwrap().to_ascii_lowercase();
                assert!(request.starts_with("post /v1/account/sessions/token http/1.1\r\n"));
                assert!(request.contains("\r\nx-appwrite-project: test-project\r\n"));
                let body = r#"{"$id":"session-id","userName":"Test User"}"#;
                stream.write_all(format!(
                    "HTTP/1.1 201 Created\r\nSet-Cookie: a_session_test-project=session-value; HttpOnly\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                ).as_bytes()).await.unwrap();
            });
            let session = exchange(&config, &Token {
                id: "token-id".into(),
                secret: "one-time-secret".into(),
                legacy: false,
            }).await.unwrap();
            mock.await.unwrap();
            assert_eq!(session.user_name, "Test User");
            assert!(session.cookie.as_ref().unwrap().is_sensitive());
        });
    }

    #[test]
    fn creates_and_caches_appwrite_jwt_using_session_cookie() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let config = config(&format!("http://{}/v1", listener.local_addr().unwrap())).unwrap();
            let mock = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap();
                let req = std::str::from_utf8(&buf[..n]).unwrap().to_ascii_lowercase();
                assert!(req.starts_with("post /v1/account/jwt http/1.1\r\n"));
                assert!(req.contains("\r\nx-appwrite-project: test-project\r\n"));
                assert!(req.contains("\r\ncookie: a_session_test-project=session-value\r\n"));
                let body = r#"{"jwt":"eyJhbGciOiJIUzI1NiJ9.test.sig"}"#;
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            });
            let mut cookie =
                reqwest::header::HeaderValue::from_static("a_session_test-project=session-value");
            cookie.set_sensitive(true);
            let session = Session {
                _id: "sess-1".into(),
                user_id: "usr-1".into(),
                user_name: "Alice".into(),
                cookie: Some(cookie),
                jwt_cache: Arc::new(Mutex::new(None)),
            };
            let jwt1 = session.create_jwt(&config).await.unwrap();
            let jwt2 = session.create_jwt(&config).await.unwrap();
            mock.await.unwrap();
            assert_eq!(jwt1, "eyJhbGciOiJIUzI1NiJ9.test.sig");
            assert_eq!(jwt2, jwt1);
        });
    }

    #[test]
    fn fallback_session_file_round_trips_and_rejects_other_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let cfg = config("https://example.com/v1").unwrap();
        let other = Config::from_values(|key| match key {
            "APPWRITE_ENDPOINT" => Some("https://example.com/v1".into()),
            "APPWRITE_PROJECT_ID" => Some("other-project".into()),
            _ => None,
        })
        .unwrap();

        let stored = StoredSession {
            endpoint: cfg.endpoint.as_str().to_owned(),
            project: cfg.project.clone(),
            id: "sess-1".into(),
            user_id: "usr-1".into(),
            user_name: "Naira".into(),
            cookie: "a_session_test-project=secret-val".into(),
        };
        let json = serde_json::to_string(&stored).unwrap();
        write_fallback_session(&path, &json).unwrap();
        let raw = fs::read_to_string(&path).unwrap();

        let restored = parse_stored_session(&cfg, &raw).unwrap();
        assert_eq!(restored.user_id, "usr-1");
        assert_eq!(restored.display_name(), "Naira");
        assert!(restored.cookie.unwrap().is_sensitive());
        assert!(parse_stored_session(&other, &raw).is_none());
    }
}
