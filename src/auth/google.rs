//! Google sign-in: OAuth 2.0 authorization code + PKCE (S256) with a loopback
//! redirect, for a Desktop-app client (`installed` JSON). Only the refresh token
//! is stored (keychain key `google`); access tokens live in memory.
//!
//! Nothing here prints or logs a token, and every error is content-free
//! (HTTP status or endpoint kind only, never a response body).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Mutex};
use url::Url;

use super::granola::{pkce_challenge, random_b64};
use super::store;
use crate::sources::SourceError;

pub const SCOPES: [&str; 2] = [
    "https://www.googleapis.com/auth/drive.readonly",
    "https://www.googleapis.com/auth/calendar.readonly",
];
const AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const ISSUER: &str = "https://accounts.google.com";
pub const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const KEYRING_KEY: &str = "google";
const REFRESH_SKEW_SECS: i64 = 60;
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// The stored session can no longer be used (or none exists); sign in again.
#[derive(Debug, thiserror::Error)]
#[error("Google session expired or missing; sign in again")]
pub struct GoogleReconnect;

/// The authorization code exchange itself was rejected.
#[derive(Debug, thiserror::Error)]
#[error("Google rejected the sign-in (authorization code exchange failed)")]
pub struct GoogleSignInFailed;

/// Base URLs of the Google APIs; tests point these at a local fake server.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub calendar: String,
    pub drive: String,
    pub docs: String,
    pub token: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            calendar: "https://www.googleapis.com/calendar/v3".into(),
            drive: "https://www.googleapis.com/drive/v3".into(),
            docs: "https://docs.googleapis.com/v1".into(),
            token: TOKEN_ENDPOINT.into(),
        }
    }
}

impl Endpoints {
    /// Every API under one base URL (`/calendar/v3`, `/drive/v3`, `/docs/v1`, `/token`).
    pub fn local(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            calendar: format!("{base}/calendar/v3"),
            drive: format!("{base}/drive/v3"),
            docs: format!("{base}/docs/v1"),
            token: format!("{base}/token"),
        }
    }
}

/// `google-client.json` next to the config file (`~/.config/vaire/`; `%APPDATA%\vaire\` on Windows).
pub fn default_client_file() -> Option<PathBuf> {
    crate::config::default_config_path().map(|p| p.with_file_name("google-client.json"))
}

#[derive(Debug, Clone)]
pub struct ClientFile {
    pub client_id: String,
    pub client_secret: Option<String>,
}

impl ClientFile {
    pub fn load(path: &Path) -> Result<ClientFile> {
        #[derive(Deserialize)]
        struct Installed {
            client_id: String,
            client_secret: Option<String>,
        }
        #[derive(Deserialize)]
        struct File {
            installed: Option<Installed>,
            web: Option<Value>,
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading Google client file {}", path.display()))?;
        let file: File = serde_json::from_str(&text).context("Google client file is not valid JSON")?;
        let i = file.installed.filter(|i| !i.client_id.is_empty()).ok_or_else(|| {
            if file.web.is_some() {
                anyhow!("this is not a Google 'Desktop app' client file (it is a 'Web application' client); create an OAuth client of type Desktop app")
            } else {
                anyhow!("this is not a Google 'Desktop app' client file (no `installed` client_id)")
            }
        })?;
        Ok(ClientFile { client_id: i.client_id, client_secret: i.client_secret.filter(|s| !s.is_empty()) })
    }
}

/// Validates `src` as a Desktop-app client file and installs it at `dest` (parent dir created).
/// The file is written to a temp file beside `dest` with mode 0o600 and renamed into place, so
/// it is never readable by others, not even briefly.
pub fn install_client_file(src: &Path, dest: &Path) -> Result<()> {
    ClientFile::load(src)?;
    let bytes = std::fs::read(src).with_context(|| format!("reading Google client file {}", src.display()))?;
    let dir = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(format!(".google-client.json.{}.tmp", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let _ = std::fs::remove_file(&tmp);
        let mut f = opts.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, dest)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::Error::new(e).context(format!("writing Google client file {}", dest.display())));
    }
    Ok(())
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(HTTP_TIMEOUT).build()?)
}

/// Maps a failed token-endpoint response. A 401 or `invalid_grant` on refresh means sign in again.
fn token_error(is_refresh: bool, status: u16, error: Option<&str>) -> anyhow::Error {
    match (is_refresh, status, error) {
        (true, 401, _) | (true, _, Some("invalid_grant" | "invalid_client")) => GoogleReconnect.into(),
        (false, 400 | 401, _) => GoogleSignInFailed.into(),
        (_, s, _) => anyhow!("Google token endpoint failed with status {s}"),
    }
}

struct Grant {
    access: String,
    refresh: Option<String>,
    expires_at: i64,
    scope: Option<String>,
}

async fn token_request(client: &reqwest::Client, endpoint: &str, cf: &ClientFile, mut form: Vec<(&str, String)>) -> Result<Grant> {
    let is_refresh = form.iter().any(|(k, v)| *k == "grant_type" && v == "refresh_token");
    form.push(("client_id", cf.client_id.clone()));
    if let Some(s) = &cf.client_secret {
        form.push(("client_secret", s.clone()));
    }
    let r = client.post(endpoint).form(&form).send().await.map_err(|e| {
        if e.is_timeout() { anyhow!("Google token endpoint timed out") } else { anyhow!("Google token endpoint unreachable") }
    })?;
    let status = r.status();
    if !status.is_success() {
        let error = r.json::<Value>().await.ok().and_then(|v| v["error"].as_str().map(str::to_string));
        return Err(token_error(is_refresh, status.as_u16(), error.as_deref()));
    }
    let v: Value = r.json().await.map_err(|_| anyhow!("Google token response was not valid JSON"))?;
    let access = v["access_token"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("Google token response had no access token"))?;
    Ok(Grant {
        access: access.to_string(),
        refresh: v["refresh_token"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
        expires_at: now_secs() + v["expires_in"].as_i64().unwrap_or(3600),
        scope: v["scope"].as_str().map(str::to_string),
    })
}

/// Exchanges the stored refresh token for a fresh access token at `endpoint`.
async fn refresh(cf: &ClientFile, endpoint: &str, refresh_token: &str) -> Result<(String, i64)> {
    let g = token_request(
        &http()?,
        endpoint,
        cf,
        vec![("grant_type", "refresh_token".into()), ("refresh_token", refresh_token.to_string())],
    )
    .await?;
    Ok((g.access, g.expires_at))
}

/// Same as [`refresh`], reading the refresh token from the keychain.
pub async fn refresh_stored(client_file: &Path, endpoint: &str) -> Result<(String, i64)> {
    let cf = ClientFile::load(client_file)?;
    let rt = store::get(KEYRING_KEY)?.ok_or(GoogleReconnect)?;
    refresh(&cf, endpoint, &rt).await
}

/// A valid access token from the stored refresh token. Interactive sign-in is `sign_in`.
pub async fn access_token(client_file: &Path) -> Result<String> {
    Ok(refresh_stored(client_file, TOKEN_ENDPOINT).await?.0)
}

/// True when a refresh token is stored.
pub fn is_signed_in() -> Result<bool> {
    Ok(store::get(KEYRING_KEY)?.is_some())
}

/// Something that hands out access tokens. Production uses [`KeyringAuth`]; tests use [`StaticToken`].
#[async_trait]
pub trait AccessToken: Send + Sync {
    async fn access_token(&self) -> Result<String>;
}

pub struct StaticToken(pub String);

#[async_trait]
impl AccessToken for StaticToken {
    async fn access_token(&self) -> Result<String> {
        Ok(self.0.clone())
    }
}

/// Refreshes from the keychain and caches the access token until shortly before it expires.
pub struct KeyringAuth {
    client_file: PathBuf,
    cached: Mutex<Option<(String, i64)>>,
}

impl KeyringAuth {
    pub fn new(client_file: PathBuf) -> Arc<dyn AccessToken> {
        Arc::new(Self { client_file, cached: Mutex::new(None) })
    }
}

#[async_trait]
impl AccessToken for KeyringAuth {
    async fn access_token(&self) -> Result<String> {
        let mut cached = self.cached.lock().await;
        if let Some((tok, exp)) = cached.as_ref() {
            if exp - now_secs() > REFRESH_SKEW_SECS {
                return Ok(tok.clone());
            }
        }
        let fresh = refresh_stored(&self.client_file, TOKEN_ENDPOINT).await?;
        *cached = Some(fresh.clone());
        Ok(fresh.0)
    }
}

/// Test hook: refresh against `endpoint` with an explicit refresh token (no keychain).
pub async fn refresh_with(client_file: &Path, endpoint: &str, refresh_token: &str) -> Result<String> {
    Ok(refresh(&ClientFile::load(client_file)?, endpoint, refresh_token).await?.0)
}

// ---- loopback sign-in ----

#[derive(Debug, PartialEq, Eq)]
pub struct CallbackReply {
    pub code: Option<String>,
    pub error: Option<String>,
}

/// Validates one request target against this attempt: exact path, our `state`, and
/// (when present) Google's `iss`. Anything else is ignored.
pub fn parse_callback(redirect_uri: &str, state: &str, target: &str) -> Option<CallbackReply> {
    let base = Url::parse(redirect_uri).ok()?;
    let url = base.join(target).ok()?;
    if url.origin() != base.origin() || url.path() != base.path() {
        return None;
    }
    let get = |k: &str| url.query_pairs().find(|(key, _)| key == k).map(|(_, v)| v.into_owned());
    if get("state").as_deref() != Some(state) || get("iss").is_some_and(|iss| iss != ISSUER) {
        return None;
    }
    Some(CallbackReply { code: get("code"), error: get("error") })
}

async fn start_loopback(state: String) -> Result<(String, oneshot::Receiver<CallbackReply>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.context("binding loopback port")?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let (tx, rx) = oneshot::channel();
    let uri = redirect_uri.clone();
    tokio::spawn(async move {
        let mut tx = Some(tx);
        while tx.is_some() {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let mut buf = vec![0u8; 8192];
            let mut len = 0;
            while len < buf.len() {
                match tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf[len..])).await {
                    Ok(Ok(n)) if n > 0 => {
                        len += n;
                        if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            let head = String::from_utf8_lossy(&buf[..len]).into_owned();
            let mut lines = head.split("\r\n");
            let mut first = lines.next().unwrap_or("").split(' ');
            let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or("/"));
            let want_host = format!("127.0.0.1:{port}");
            let host_ok = lines.filter_map(|l| l.split_once(':')).any(|(k, v)| k.eq_ignore_ascii_case("host") && v.trim() == want_host);
            let reply = if method == "GET" && host_ok { parse_callback(&uri, &state, target) } else { None };
            let (status, body) = match reply {
                Some(_) => ("200 OK", "Return to Vaire."),
                None => ("404 Not Found", ""),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
            if let (Some(r), Some(tx)) = (reply, tx.take()) {
                let _ = tx.send(r);
            }
        }
    });
    Ok((redirect_uri, rx))
}

fn open_browser(url: &str) {
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("cmd").args(["/c", "start", "", url]).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if result.is_err() {
        eprintln!("Could not open a browser automatically.");
    }
}

/// Interactive sign-in. Opens the browser, waits for the loopback callback, stores the refresh token.
pub async fn sign_in(client_file: &Path) -> Result<()> {
    let cf = ClientFile::load(client_file)?;
    let verifier = random_b64(48);
    let state = random_b64(32);
    let (redirect_uri, reply) = start_loopback(state.clone()).await?;
    let mut url = Url::parse(AUTH_ENDPOINT)?;
    url.query_pairs_mut()
        .append_pair("client_id", &cf.client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("state", &state)
        .append_pair("code_challenge", &pkce_challenge(&verifier))
        .append_pair("code_challenge_method", "S256");
    println!("Sign in to Google in your browser. If it does not open, visit:\n{url}");
    open_browser(url.as_str());

    let reply = tokio::time::timeout(SIGN_IN_TIMEOUT, reply)
        .await
        .context("timed out waiting for the Google sign-in callback")?
        .context("sign-in callback server stopped")?;
    if let Some(e) = reply.error {
        bail!("Google authorization failed: {e}");
    }
    let code = reply.code.ok_or_else(|| anyhow!("Google callback carried no code"))?;
    let g = token_request(
        &http()?,
        TOKEN_ENDPOINT,
        &cf,
        vec![
            ("grant_type", "authorization_code".into()),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", redirect_uri),
        ],
    )
    .await?;
    let granted = g.scope.unwrap_or_default();
    if let Some(missing) = SCOPES.iter().find(|s| !granted.split(' ').any(|g| g == **s)) {
        bail!("Google sign-in did not grant the read-only scope {missing}");
    }
    let rt = g.refresh.ok_or_else(|| anyhow!("Google returned no refresh token; revoke Vaire's access in your Google account and sign in again"))?;
    store::set(KEYRING_KEY, &rt)
}

/// Maps an access-token failure to a content-free `SourceError`.
pub fn auth_failure(e: &anyhow::Error) -> SourceError {
    if e.is::<GoogleReconnect>() {
        SourceError::Unavailable("google: session expired or missing; sign in again".into())
    } else {
        SourceError::Unavailable("google: could not get an access token".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URI: &str = "http://127.0.0.1:5555/callback";

    #[test]
    fn callback_checks_state_path_and_issuer() {
        assert_eq!(parse_callback(URI, "s", "/callback?code=c&state=s").unwrap().code.as_deref(), Some("c"));
        assert!(parse_callback(URI, "s", "/callback?code=c&state=x").is_none());
        assert!(parse_callback(URI, "s", "/other?code=c&state=s").is_none());
        assert!(parse_callback(URI, "s", "/callback?code=c&state=s&iss=https://evil.example").is_none());
        assert!(parse_callback(URI, "s", "/callback?code=c&state=s&iss=https://accounts.google.com").is_some());
    }

    #[test]
    fn token_errors() {
        assert!(token_error(true, 401, None).is::<GoogleReconnect>());
        assert!(token_error(true, 400, Some("invalid_grant")).is::<GoogleReconnect>());
        assert!(token_error(false, 400, Some("invalid_grant")).is::<GoogleSignInFailed>());
        assert_eq!(token_error(true, 500, None).to_string(), "Google token endpoint failed with status 500");
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vaire-gclient-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn install_client_file_accepts_installed_and_sets_0600() {
        let d = scratch("ok");
        let src = d.join("src.json");
        std::fs::write(&src, r#"{"installed":{"client_id":"id.example.com","client_secret":"s"}}"#).unwrap();
        let dest = d.join("nested").join("google-client.json");
        install_client_file(&src, &dest).unwrap();
        assert_eq!(ClientFile::load(&dest).unwrap().client_id, "id.example.com");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // No temp file is left behind.
        assert_eq!(std::fs::read_dir(dest.parent().unwrap()).unwrap().count(), 1);
        // Installing over an existing file replaces it.
        install_client_file(&src, &dest).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn install_client_file_rejects_web_client() {
        let d = scratch("web");
        let src = d.join("src.json");
        std::fs::write(&src, r#"{"web":{"client_id":"id.example.com"}}"#).unwrap();
        let dest = d.join("google-client.json");
        let err = install_client_file(&src, &dest).unwrap_err();
        assert!(format!("{err:#}").contains("Desktop app"), "{err:#}");
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
