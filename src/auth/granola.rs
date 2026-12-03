//! Granola MCP sign-in: OAuth 2.0 authorization code + PKCE (S256) against
//! Granola's authorization server, with dynamic client registration and a
//! loopback redirect. Modelled on Yogurt's MIT-licensed `granolaOAuth.ts`.
//!
//! Tokens are stored as JSON in the OS keychain under key `granola`. Nothing
//! here prints or logs a token.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use url::Url;

use super::store;

pub const RESOURCE: &str = "https://mcp.granola.ai/mcp";
const RESOURCE_METADATA: &str = "https://mcp.granola.ai/.well-known/oauth-protected-resource/mcp";
const ISSUER: &str = "https://mcp-auth.granola.ai";
const AUTH_METADATA: &str = "https://mcp-auth.granola.ai/.well-known/oauth-authorization-server";
const SCOPE: &str = "mcp offline_access";
const KEYRING_KEY: &str = "granola";
/// Refresh when this little time is left, so one run (list, fetch, a long backfill) outlives neither
/// its connect-time token nor a 401.
const REFRESH_SKEW_SECS: i64 = 15 * 60;
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

/// Granola refused access (HTTP 403 or `access_denied`).
#[derive(Debug, thiserror::Error)]
#[error("Granola denied access (workspace admin may have disabled MCP access)")]
pub struct GranolaDenied;

/// The code exchange itself was rejected (not an expired session).
#[derive(Debug, thiserror::Error)]
#[error("Granola rejected the sign-in (authorization code exchange failed with 401)")]
pub struct GranolaSignInFailed;

/// The stored session can no longer be used; sign in again.
#[derive(Debug, thiserror::Error)]
#[error("Granola session expired; sign in again")]
pub struct GranolaReconnect;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GranolaToken {
    pub client_id: String,
    pub access: String,
    pub refresh: Option<String>,
    /// Unix seconds.
    pub expires_at: Option<i64>,
}

struct Endpoints {
    register: String,
    authorize: String,
    token: String,
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?)
}

pub(super) fn random_b64(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    for b in buf.iter_mut() {
        *b = rand::random::<u8>();
    }
    URL_SAFE_NO_PAD.encode(buf)
}

pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// An endpoint from metadata must be https on the Granola issuer, with no credentials or fragment.
fn issuer_url(value: &Value) -> Result<String> {
    let s = value.as_str().ok_or_else(|| anyhow!("Granola metadata is missing an endpoint"))?;
    let url = Url::parse(s)?;
    if url.origin().ascii_serialization() != ISSUER
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        bail!("Granola metadata endpoint is outside the expected issuer");
    }
    Ok(url.to_string())
}

async fn read_metadata(client: &reqwest::Client, url: &str) -> Result<Value> {
    let r = client.get(url).send().await.context("fetching Granola metadata")?;
    match r.status().as_u16() {
        403 => Err(GranolaDenied.into()),
        200..=299 => Ok(r.json().await.context("parsing Granola metadata")?),
        s => bail!("Granola metadata request failed with status {s}"),
    }
}

async fn metadata(client: &reqwest::Client) -> Result<Endpoints> {
    let resource = read_metadata(client, RESOURCE_METADATA).await?;
    let servers_ok = resource["authorization_servers"]
        .as_array()
        .is_some_and(|a| a.iter().any(|s| s == ISSUER));
    if resource["resource"] != RESOURCE || !servers_ok {
        bail!("Granola resource metadata did not match the expected resource");
    }
    let auth = read_metadata(client, AUTH_METADATA).await?;
    let s256 = auth["code_challenge_methods_supported"]
        .as_array()
        .is_some_and(|a| a.iter().any(|m| m == "S256"));
    if auth["issuer"] != ISSUER || !s256 {
        bail!("Granola authorization server metadata did not match (issuer or S256)");
    }
    Ok(Endpoints {
        register: issuer_url(&auth["registration_endpoint"])?,
        authorize: issuer_url(&auth["authorization_endpoint"])?,
        token: issuer_url(&auth["token_endpoint"])?,
    })
}

/// What the loopback server hands back for a valid callback.
#[derive(Debug, PartialEq, Eq)]
pub struct CallbackReply {
    pub code: Option<String>,
    pub error: Option<String>,
}

/// Validates one request target against this attempt. Anything that is not the
/// exact path, carrying exactly our `state` (and the right `iss`, if present), is ignored.
pub fn parse_callback(redirect_uri: &str, state: &str, target: &str) -> Option<CallbackReply> {
    let base = Url::parse(redirect_uri).ok()?;
    let url = base.join(target).ok()?;
    if url.origin() != base.origin() || url.path() != base.path() {
        return None;
    }
    let get = |k: &str| url.query_pairs().find(|(key, _)| key == k).map(|(_, v)| v.into_owned());
    if get("state").as_deref() != Some(state) {
        return None;
    }
    if get("iss").is_some_and(|iss| iss != ISSUER) {
        return None;
    }
    Some(CallbackReply { code: get("code"), error: get("error") })
}

struct Loopback {
    redirect_uri: String,
    reply: oneshot::Receiver<CallbackReply>,
}

async fn start_loopback(state: String) -> Result<Loopback> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.context("binding loopback port")?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let (tx, reply) = oneshot::channel();
    let uri = redirect_uri.clone();
    tokio::spawn(async move {
        let mut tx = Some(tx);
        while tx.is_some() {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let mut buf = vec![0u8; 8192];
            let mut len = 0;
            // Read until the end of the request head or the buffer fills.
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
            let host_ok = lines
                .filter_map(|l| l.split_once(':'))
                .any(|(k, v)| k.eq_ignore_ascii_case("host") && v.trim() == uri.trim_start_matches("http://").trim_end_matches("/callback"));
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
    Ok(Loopback { redirect_uri, reply })
}

fn open_browser(url: &str) {
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if cfg!(target_os = "windows") {
        // `start` treats the first quoted argument as a window title; the empty "" is that title.
        std::process::Command::new("cmd").args(["/c", "start", "", url]).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if result.is_err() {
        eprintln!("Could not open a browser automatically.");
    }
}

fn token_from_response(client_id: &str, v: &Value, old_refresh: Option<&str>) -> Result<GranolaToken> {
    let access = v["access_token"].as_str().filter(|s| !s.is_empty());
    let bearer = v["token_type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("bearer"));
    let Some(access) = access.filter(|_| bearer) else {
        bail!("Granola token response was missing an access token or was not a bearer token");
    };
    Ok(GranolaToken {
        client_id: client_id.to_string(),
        access: access.to_string(),
        refresh: v["refresh_token"].as_str().map(str::to_string).or_else(|| old_refresh.map(str::to_string)),
        expires_at: v["expires_in"].as_i64().map(|s| now_secs() + s),
    })
}

/// Maps a failed token-endpoint response. A 401 means "session expired" only for a refresh.
fn token_error(is_refresh: bool, status: u16, error: Option<&str>) -> anyhow::Error {
    match (status, error) {
        (401, _) if !is_refresh => GranolaSignInFailed.into(),
        (401, _) | (_, Some("invalid_grant" | "invalid_client")) => GranolaReconnect.into(),
        (403, _) | (_, Some("access_denied")) => GranolaDenied.into(),
        (s, e) => anyhow!("Granola token endpoint failed with status {s} ({})", e.unwrap_or("no error code")),
    }
}

/// Converts an MCP error from the Granola endpoint: HTTP 403 becomes `GranolaDenied`.
pub fn mcp_error(e: crate::mcp::McpError) -> anyhow::Error {
    match e {
        crate::mcp::McpError::Forbidden => GranolaDenied.into(),
        other => other.into(),
    }
}

async fn exchange(
    client: &reqwest::Client,
    endpoint: &str,
    client_id: &str,
    mut form: Vec<(&str, String)>,
    old_refresh: Option<&str>,
) -> Result<GranolaToken> {
    form.push(("client_id", client_id.to_string()));
    form.push(("resource", RESOURCE.to_string()));
    let r = client.post(endpoint).form(&form).send().await.context("calling Granola token endpoint")?;
    let status = r.status();
    if !status.is_success() {
        let error = r.json::<Value>().await.ok().and_then(|v| v["error"].as_str().map(str::to_string));
        let is_refresh = form.iter().any(|(k, v)| *k == "grant_type" && v == "refresh_token");
        return Err(token_error(is_refresh, status.as_u16(), error.as_deref()));
    }
    token_from_response(client_id, &r.json().await.context("parsing Granola token response")?, old_refresh)
}

enum Attempt {
    InvalidScope,
    Done(GranolaToken),
}

async fn attempt(client: &reqwest::Client, ep: &Endpoints, scope: Option<&str>) -> Result<Attempt> {
    let verifier = random_b64(48);
    let state = random_b64(32);
    let lb = start_loopback(state.clone()).await?;

    let mut reg = json!({
        "client_name": "Vaire",
        "redirect_uris": [lb.redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if let Some(s) = scope {
        reg["scope"] = json!(s);
    }
    let r = client.post(&ep.register).json(&reg).send().await.context("registering Granola client")?;
    if !r.status().is_success() {
        let status = r.status().as_u16();
        let error = r.json::<Value>().await.ok().and_then(|v| v["error"].as_str().map(str::to_string));
        if scope.is_some() && status == 400 && error.as_deref() == Some("invalid_scope") {
            return Ok(Attempt::InvalidScope);
        }
        if status == 403 {
            return Err(GranolaDenied.into());
        }
        bail!("Granola client registration failed with status {status} ({})", error.as_deref().unwrap_or("no error code"));
    }
    let client_id = r.json::<Value>().await?["client_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("Granola registration response had no client_id"))?;

    let mut url = Url::parse(&ep.authorize)?;
    {
        let mut q = url.query_pairs_mut();
        q.clear()
            .append_pair("client_id", &client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &lb.redirect_uri)
            .append_pair("resource", RESOURCE);
        if let Some(s) = scope {
            q.append_pair("scope", s);
        }
        q.append_pair("state", &state)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &pkce_challenge(&verifier));
    }
    println!("Sign in to Granola in your browser. If it does not open, visit:\n{url}");
    open_browser(url.as_str());

    let reply = tokio::time::timeout(SIGN_IN_TIMEOUT, lb.reply)
        .await
        .context("timed out waiting for the Granola sign-in callback")?
        .context("sign-in callback server stopped")?;
    if scope.is_some() && reply.error.as_deref() == Some("invalid_scope") {
        return Ok(Attempt::InvalidScope);
    }
    if reply.error.as_deref() == Some("access_denied") {
        return Err(GranolaDenied.into());
    }
    if let Some(e) = reply.error {
        bail!("Granola authorization failed: {e}");
    }
    let code = reply.code.ok_or_else(|| anyhow!("Granola callback carried no code"))?;
    let token = exchange(
        client,
        &ep.token,
        &client_id,
        vec![
            ("grant_type", "authorization_code".into()),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", lb.redirect_uri),
        ],
        None,
    )
    .await?;
    Ok(Attempt::Done(token))
}

fn save(token: &GranolaToken) -> Result<()> {
    store::set(KEYRING_KEY, &serde_json::to_string(token)?)
}

fn load() -> Result<Option<GranolaToken>> {
    store::get(KEYRING_KEY)?
        .map(|s| serde_json::from_str(&s).context("stored Granola token is not valid JSON"))
        .transpose()
}

/// Interactive sign-in. Opens the browser, waits for the callback, stores the token.
pub async fn sign_in() -> Result<GranolaToken> {
    let client = http()?;
    let ep = metadata(&client).await?;
    // Some issuers reject the scope; retry once with the issuer defaults.
    for scope in [Some(SCOPE), None] {
        if let Attempt::Done(token) = attempt(&client, &ep, scope).await? {
            save(&token)?;
            return Ok(token);
        }
    }
    Err(GranolaDenied.into())
}

/// Serializes token refreshes so concurrent callers share one refresh (single-flight): refresh
/// tokens may rotate, so two simultaneous refreshes could invalidate each other.
static REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn refresh_stored() -> Result<GranolaToken> {
    let old = load()?.ok_or(GranolaReconnect)?;
    let refresh = old.refresh.clone().ok_or(GranolaReconnect)?;
    let client = http()?;
    let ep = metadata(&client).await?;
    let token = exchange(
        &client,
        &ep.token,
        &old.client_id,
        vec![("grant_type", "refresh_token".into()), ("refresh_token", refresh.clone())],
        Some(&refresh),
    )
    .await?;
    save(&token)?;
    Ok(token)
}

/// Refreshes the stored token regardless of expiry and stores the result.
pub async fn force_refresh() -> Result<GranolaToken> {
    let _guard = REFRESH_LOCK.lock().await;
    refresh_stored().await
}

/// Under the refresh lock: reload the token (a concurrent caller may have just refreshed it) and
/// refresh only if it is still stale.
async fn token_single_flight<L, R, Fut>(load: L, refresh: R) -> Result<String>
where
    L: Fn() -> Result<Option<GranolaToken>>,
    R: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<GranolaToken>>,
{
    let _guard = REFRESH_LOCK.lock().await;
    let token = load()?.ok_or(GranolaReconnect)?;
    let stale = token.expires_at.is_some_and(|e| e - now_secs() <= REFRESH_SKEW_SECS);
    if stale {
        return Ok(refresh().await?.access);
    }
    Ok(token.access)
}

/// A valid access token, refreshing first when it is about to expire. Safe to call concurrently.
pub async fn access_token() -> Result<String> {
    token_single_flight(load, refresh_stored).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const URI: &str = "http://127.0.0.1:5555/callback";

    #[test]
    fn pkce_matches_rfc7636_vector() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn callback_requires_path_and_state() {
        let ok = parse_callback(URI, "s1", "/callback?code=abc&state=s1").unwrap();
        assert_eq!(ok.code.as_deref(), Some("abc"));
        assert!(parse_callback(URI, "s1", "/callback?code=abc&state=other").is_none());
        assert!(parse_callback(URI, "s1", "/callback?code=abc").is_none());
        assert!(parse_callback(URI, "s1", "/other?code=abc&state=s1").is_none());
        assert!(parse_callback(URI, "s1", "/callback?code=abc&state=s1&iss=https://evil.example").is_none());
        let iss = format!("/callback?code=abc&state=s1&iss={ISSUER}");
        assert!(parse_callback(URI, "s1", &iss).is_some());
    }

    #[test]
    fn callback_reports_error() {
        let r = parse_callback(URI, "s1", "/callback?error=access_denied&state=s1").unwrap();
        assert_eq!(r.error.as_deref(), Some("access_denied"));
        assert!(r.code.is_none());
    }

    #[test]
    fn token_401_means_reconnect_only_for_refresh() {
        assert!(token_error(true, 401, None).is::<GranolaReconnect>());
        assert!(token_error(false, 401, None).is::<GranolaSignInFailed>());
        assert!(token_error(false, 400, Some("invalid_grant")).is::<GranolaReconnect>());
        assert!(token_error(false, 403, None).is::<GranolaDenied>());
        assert!(mcp_error(crate::mcp::McpError::Forbidden).is::<GranolaDenied>());
        assert!(!mcp_error(crate::mcp::McpError::NotAllowed).is::<GranolaDenied>());
    }

    #[test]
    fn issuer_url_rejects_foreign_hosts() {
        assert!(issuer_url(&json!("https://mcp-auth.granola.ai/oauth2/token")).is_ok());
        assert!(issuer_url(&json!("https://evil.example/token")).is_err());
        assert!(issuer_url(&json!("https://user@mcp-auth.granola.ai/token")).is_err());
    }

    #[test]
    fn token_response_keeps_old_refresh_when_none_returned() {
        let v = json!({"access_token": "a", "token_type": "Bearer", "expires_in": 100});
        let t = token_from_response("cid", &v, Some("old")).unwrap();
        assert_eq!(t.refresh.as_deref(), Some("old"));
        assert!(t.expires_at.unwrap() > now_secs());
        assert!(token_from_response("cid", &json!({"access_token": "a", "token_type": "mac"}), None).is_err());
    }

    #[tokio::test]
    async fn concurrent_callers_share_one_refresh() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        let stale = GranolaToken { client_id: "c".into(), access: "old".into(), refresh: Some("r".into()), expires_at: Some(now_secs() - 5) };
        let store = Arc::new(Mutex::new(stale));
        let refreshes = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..10 {
            let (store, refreshes) = (store.clone(), refreshes.clone());
            tasks.push(tokio::spawn(async move {
                let s2 = store.clone();
                token_single_flight(
                    move || Ok(Some(store.lock().unwrap().clone())),
                    move || {
                        let (s, n) = (s2.clone(), refreshes.clone());
                        async move {
                            n.fetch_add(1, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            let fresh = GranolaToken { client_id: "c".into(), access: "new".into(), refresh: Some("r2".into()), expires_at: Some(now_secs() + 3600) };
                            *s.lock().unwrap() = fresh.clone();
                            Ok(fresh)
                        }
                    },
                )
                .await
                .unwrap()
            }));
        }
        for t in tasks {
            assert_eq!(t.await.unwrap(), "new");
        }
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn token_with_under_fifteen_minutes_left_is_refreshed() {
        let tok = |access: &str, left: i64| GranolaToken { client_id: "c".into(), access: access.into(), refresh: Some("r".into()), expires_at: Some(now_secs() + left) };
        let fresh = || async { Ok(tok("new", 3600)) };
        // 10 minutes left: refreshed. 20 minutes left: kept.
        assert_eq!(token_single_flight(|| Ok(Some(tok("old", 600))), fresh).await.unwrap(), "new");
        assert_eq!(token_single_flight(|| Ok(Some(tok("old", 1200))), fresh).await.unwrap(), "old");
    }
}
