//! Shared read-only HTTP access to the Google APIs (GET only). Errors carry the
//! endpoint kind and HTTP status, never a response body or URL.

use std::sync::Arc;

use serde_json::Value;

use crate::auth::google::{auth_failure, AccessToken, HTTP_TIMEOUT};
use crate::sources::SourceError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Status(u16),
    Auth(String),
    Transport,
    Timeout,
    Malformed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub kind: String,
    pub failure: Failure,
    /// The error body named a source-wide reason (quota, scopes, API disabled). Only the
    /// reason codes are read from the body; its text is never kept.
    pub source_wide: bool,
}

/// Reasons that mean the whole source is affected, not one file (normalised: lowercase, no `_`).
const SOURCE_WIDE_REASONS: [&str; 10] = [
    "ratelimitexceeded",
    "userratelimitexceeded",
    "dailylimitexceeded",
    "quotaexceeded",
    "accessnotconfigured",
    "insufficientpermissions",
    "insufficientscopes",
    "autherror",
    "accesstokenscopeinsufficient",
    "servicedisabled",
];

/// True when a Google error body (`error.errors[].reason`, `error.status`, `error.details[].reason`)
/// names a source-wide reason.
fn body_is_source_wide(body: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(body) else { return false };
    let e = &v["error"];
    let reasons = e["errors"].as_array().into_iter().flatten().map(|x| &x["reason"])
        .chain(e["details"].as_array().into_iter().flatten().map(|x| &x["reason"]))
        .chain(std::iter::once(&e["status"]));
    reasons.filter_map(Value::as_str).any(|r| {
        let n = r.to_ascii_lowercase().replace('_', "");
        SOURCE_WIDE_REASONS.contains(&n.as_str())
    })
}

impl ApiError {
    pub fn status(&self) -> Option<u16> {
        match self.failure {
            Failure::Status(s) => Some(s),
            _ => None,
        }
    }
}

impl ApiError {
    /// For a request about one document: a 4xx about that document (404, or a 403 with a per-file
    /// reason) or a malformed body is `SourceError::Failed`. Auth, network, timeouts, 401, 429, any
    /// 5xx (an outage) and a 403 with a source-wide reason stay `Unavailable`.
    pub fn for_one_doc(self) -> SourceError {
        let per_doc = match self.failure {
            Failure::Malformed => true,
            Failure::Status(s) => (400..500).contains(&s) && s != 401 && s != 429 && !self.source_wide,
            _ => false,
        };
        let message = self.message();
        if per_doc {
            SourceError::Failed(message)
        } else {
            SourceError::Unavailable(message)
        }
    }

    fn message(self) -> String {
        let e = self;
        match e.failure {
            Failure::Status(401) => format!("google {}: HTTP 401; sign in again", e.kind),
            Failure::Status(s) => format!("google {}: HTTP {s}", e.kind),
            Failure::Auth(m) => m,
            Failure::Transport => format!("google {}: network error", e.kind),
            Failure::Timeout => format!("google {}: timed out", e.kind),
            Failure::Malformed => format!("google {}: malformed response", e.kind),
        }
    }
}

impl From<ApiError> for SourceError {
    fn from(e: ApiError) -> SourceError {
        SourceError::Unavailable(e.message())
    }
}

#[derive(Clone)]
pub struct GoogleHttp {
    client: reqwest::Client,
    auth: Arc<dyn AccessToken>,
}

impl GoogleHttp {
    pub fn new(auth: Arc<dyn AccessToken>) -> Self {
        let client = reqwest::Client::builder().timeout(HTTP_TIMEOUT).build().expect("http client");
        Self { client, auth }
    }

    /// One GET. `kind` names the endpoint in errors (for example `drive files.list`).
    pub async fn get_bytes(&self, kind: &str, url: &str, query: &[(&str, String)]) -> Result<Vec<u8>, ApiError> {
        let err = |failure| ApiError { kind: kind.to_string(), failure, source_wide: false };
        let token = self.auth.access_token().await.map_err(|e| {
            let SourceError::Unavailable(m) = auth_failure(&e) else { unreachable!() };
            err(Failure::Auth(m))
        })?;
        let url = url::Url::parse_with_params(url, query.iter().map(|(k, v)| (*k, v.as_str())))
            .map_err(|_| err(Failure::Malformed))?;
        let r = self.client.get(url).bearer_auth(token).send().await.map_err(|e| {
            err(if e.is_timeout() { Failure::Timeout } else { Failure::Transport })
        })?;
        let status = r.status();
        if !status.is_success() {
            let source_wide = status.as_u16() == 403 && r.bytes().await.is_ok_and(|b| body_is_source_wide(&b));
            return Err(ApiError { source_wide, ..err(Failure::Status(status.as_u16())) });
        }
        r.bytes().await.map(|b| b.to_vec()).map_err(|e| err(if e.is_timeout() { Failure::Timeout } else { Failure::Transport }))
    }

    pub async fn get_json(&self, kind: &str, url: &str, query: &[(&str, String)]) -> Result<Value, ApiError> {
        let bytes = self.get_bytes(kind, url, query).await?;
        serde_json::from_slice(&bytes).map_err(|_| ApiError { kind: kind.to_string(), failure: Failure::Malformed, source_wide: false })
    }
}
