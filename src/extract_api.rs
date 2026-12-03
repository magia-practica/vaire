//! Extraction through the Anthropic Messages API, with a key from the credential store.
//!
//! The trait is synchronous, so this uses reqwest's blocking client; in production it runs inside
//! `spawn_blocking`. Errors, `Debug` output and logs never carry the key, the request or the
//! response body: every error here is content-free.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::HeaderValue;
use reqwest::redirect::Policy;
use serde_json::{json, Value};

use crate::config::Config;
use crate::extract::{build_prompt, parse_model_text, ExtractError, Extraction, Extractor};
use crate::model::SourceName;

pub const ENDPOINT: &str = "https://api.anthropic.com/v1/messages";

const VERSION: &str = "2023-06-01";
const MAX_TOKENS: u32 = 8192;
const TIMEOUT: Duration = Duration::from_secs(180);
const DEFAULT_WAIT: Duration = Duration::from_secs(10);
const MAX_WAIT: Duration = Duration::from_secs(60);

type Sleep = Arc<dyn Fn(Duration) + Send + Sync>;

pub struct AnthropicApi {
    endpoint: String,
    key: String,
    timeout: Duration,
    sleep: Sleep,
}

impl fmt::Debug for AnthropicApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnthropicApi")
            .field("endpoint", &self.endpoint)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// One failed attempt: the error, whether to try again, and the server's `retry-after`.
struct Failure {
    error: ExtractError,
    retry: bool,
    wait: Option<Duration>,
}

impl Failure {
    fn retry(error: ExtractError) -> Self {
        Failure { error, retry: true, wait: None }
    }
}

impl AnthropicApi {
    pub fn new(key: String) -> Self {
        Self::with(ENDPOINT.to_string(), key, TIMEOUT, Arc::new(std::thread::sleep))
    }

    pub fn with(endpoint: String, key: String, timeout: Duration, sleep: Sleep) -> Self {
        AnthropicApi { endpoint, key, timeout, sleep }
    }

    fn attempt(
        &self,
        client: &Client,
        key: &HeaderValue,
        body: &str,
        notes: &BTreeMap<SourceName, String>,
        cfg: &Config,
    ) -> Result<Extraction, Failure> {
        let resp = client
            .post(&self.endpoint)
            .header("x-api-key", key.clone())
            .header("anthropic-version", VERSION)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .map_err(|e| Failure::retry(transport_error(&e)))?;
        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            let wait = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(|s| Duration::from_secs(s).min(MAX_WAIT));
            return Err(Failure {
                error: ExtractError::Api(format!("http {code}")),
                retry: !matches!(code, 400 | 401 | 403),
                wait,
            });
        }
        let text = resp.text().map_err(|e| Failure::retry(transport_error(&e)))?;
        let text = reply_text(&text).map_err(Failure::retry)?;
        parse_model_text(&text, notes, cfg).map_err(Failure::retry)
    }
}

/// Never uses reqwest's Display text, which can include the URL.
fn transport_error(e: &reqwest::Error) -> ExtractError {
    if e.is_timeout() {
        ExtractError::Api("timed out".into())
    } else {
        ExtractError::Api("network error".into())
    }
}

/// The concatenated `text` blocks of a Messages API reply.
fn reply_text(body: &str) -> Result<String, ExtractError> {
    let v: Value = serde_json::from_str(body).map_err(|_| ExtractError::Invalid)?;
    if v.get("stop_reason").and_then(Value::as_str) == Some("max_tokens") {
        return Err(ExtractError::Invalid);
    }
    let blocks = v.get("content").and_then(Value::as_array).ok_or(ExtractError::Invalid)?;
    let text: String = blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect();
    if text.is_empty() {
        return Err(ExtractError::Invalid);
    }
    Ok(text)
}

impl Extractor for AnthropicApi {
    fn extract(&self, notes: &BTreeMap<SourceName, String>, cfg: &Config) -> Result<Extraction, ExtractError> {
        if notes.values().all(|t| t.trim().is_empty()) {
            return Ok(Extraction::default());
        }
        let body = json!({
            "model": cfg.extraction.model,
            "max_tokens": MAX_TOKENS,
            "messages": [{"role": "user", "content": build_prompt(notes, cfg)}],
        })
        .to_string();
        // No redirects: the key must only ever go to the configured endpoint.
        let client = Client::builder()
            .timeout(self.timeout)
            .redirect(Policy::none())
            .build()
            .map_err(|_| ExtractError::Api("client error".into()))?;
        // Sensitive, so reqwest's own Debug output hides it too. A key that is not a valid
        // header value can never succeed, so it is not retried and not a network error.
        let mut key = HeaderValue::from_str(&self.key).map_err(|_| ExtractError::Api("invalid API key".into()))?;
        key.set_sensitive(true);
        let mut last = ExtractError::Invalid;
        for n in 0..2 {
            match self.attempt(&client, &key, &body, notes, cfg) {
                Ok(x) => return Ok(x),
                Err(f) => {
                    last = f.error;
                    if !f.retry {
                        break;
                    }
                    if n == 0 {
                        (self.sleep)(f.wait.unwrap_or(DEFAULT_WAIT));
                    }
                }
            }
        }
        Err(last)
    }
}
