//! `AnthropicApi` against a local fake HTTP server. The extractor is synchronous (reqwest's
//! blocking client), so these are plain `#[test]`s on plain threads, as in `spawn_blocking`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use vaire::config::{load_config, Config};
use vaire::extract::{ExtractError, Extractor};
use vaire::extract_api::AnthropicApi;
use vaire::model::SourceName;

const KEY: &str = "sk-ant-test-0000";

fn cfg() -> Config {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    fs::write(
        &p,
        "notes_repo_path = \"/tmp/notes\"\nowner_name = \"Rodion Raskolnikov\"\n\
         owner_emails = [\"rodion.raskolnikov@example.com\"]\n\
         timezone = \"America/Los_Angeles\"\nbackfill_start = \"2026-01-01\"\n",
    )
    .unwrap();
    load_config(&p).unwrap()
}

fn notes() -> BTreeMap<SourceName, String> {
    BTreeMap::from([(SourceName::Granola, "Sonya will send the deck by Friday.".to_string())])
}

const GOOD: &str = r#"{"action_items":[{"text":"Sonya sends the deck","owner_name":"Sonya","owner_email":null,"due":"2026-12-04","sources":["granola"]}],"decisions":[],"deadlines":[]}"#;

fn ok_reply(text: &str) -> Reply {
    let body = serde_json::json!({"content": [{"type": "text", "text": text}], "stop_reason": "end_turn"});
    Reply::Http(200, vec![], body.to_string())
}

enum Reply {
    Http(u16, Vec<(&'static str, String)>, String),
    /// Hold the connection open without answering.
    Stall,
}

struct Req {
    head: String,
    body: String,
}

struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Req>>>,
}

fn start(replies: Vec<Reply>) -> Fake {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://127.0.0.1:{}/v1/messages", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let queue = Arc::new(Mutex::new(replies.into_iter().collect::<std::collections::VecDeque<_>>()));
    let s = seen.clone();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(mut sock) = sock else { break };
            let (seen, queue) = (s.clone(), queue.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let n = sock.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let len: usize = head
                    .lines()
                    .filter_map(|l| l.split_once(':'))
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                    .map(|(_, v)| v.trim().parse().unwrap())
                    .unwrap_or(0);
                while buf.len() < head_end + len {
                    let n = sock.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = String::from_utf8_lossy(&buf[head_end..]).into_owned();
                seen.lock().unwrap().push(Req { head, body });
                let reply = queue.lock().unwrap().pop_front();
                match reply {
                    Some(Reply::Http(code, headers, body)) => {
                        let mut out = format!(
                            "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
                            body.len()
                        );
                        for (k, v) in headers {
                            out.push_str(&format!("{k}: {v}\r\n"));
                        }
                        out.push_str("\r\n");
                        out.push_str(&body);
                        let _ = sock.write_all(out.as_bytes());
                    }
                    Some(Reply::Stall) | None => std::thread::sleep(Duration::from_secs(2)),
                }
            });
        }
    });
    Fake { url, seen }
}

fn api(url: &str, timeout: Duration) -> (AnthropicApi, Arc<Mutex<Vec<Duration>>>) {
    let sleeps = Arc::new(Mutex::new(Vec::new()));
    let s = sleeps.clone();
    let sleep: Arc<dyn Fn(Duration) + Send + Sync> = Arc::new(move |d| s.lock().unwrap().push(d));
    (AnthropicApi::with(url.to_string(), KEY.to_string(), timeout, sleep), sleeps)
}

fn secs(v: &Arc<Mutex<Vec<Duration>>>) -> Vec<Duration> {
    v.lock().unwrap().clone()
}

#[test]
fn sends_the_prompt_with_key_and_version_headers() {
    let f = start(vec![ok_reply(GOOD)]);
    let (a, _) = api(&f.url, Duration::from_secs(10));
    let x = a.extract(&notes(), &cfg()).unwrap();
    assert_eq!(x.action_items.len(), 1);
    let seen = f.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let head = seen[0].head.to_ascii_lowercase();
    assert!(head.contains(&format!("x-api-key: {KEY}")));
    assert!(head.contains("anthropic-version: 2023-06-01"));
    let v: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(v["model"], "claude-sonnet-5-5");
    assert!(v["max_tokens"].as_u64().unwrap() >= 4096);
    assert_eq!(v["messages"].as_array().unwrap().len(), 1);
    assert_eq!(v["messages"][0]["role"], "user");
    assert!(v["messages"][0]["content"].as_str().unwrap().contains("<notes source=\"granola\">"));
}

#[test]
fn fenced_json_reply_parses() {
    let f = start(vec![ok_reply(&format!("```json\n{GOOD}\n```"))]);
    let (a, _) = api(&f.url, Duration::from_secs(10));
    assert_eq!(a.extract(&notes(), &cfg()).unwrap().action_items.len(), 1);
}

#[test]
fn retries_once_after_429_honouring_retry_after() {
    let f = start(vec![Reply::Http(429, vec![("retry-after", "7".into())], "{}".into()), ok_reply(GOOD)]);
    let (a, sleeps) = api(&f.url, Duration::from_secs(10));
    assert!(a.extract(&notes(), &cfg()).is_ok());
    assert_eq!(secs(&sleeps), vec![Duration::from_secs(7)]);
}

#[test]
fn retries_once_after_503() {
    let f = start(vec![Reply::Http(503, vec![], "{}".into()), ok_reply(GOOD)]);
    let (a, sleeps) = api(&f.url, Duration::from_secs(10));
    assert!(a.extract(&notes(), &cfg()).is_ok());
    assert_eq!(secs(&sleeps), vec![Duration::from_secs(10)]);
}

#[test]
fn non_numeric_retry_after_waits_10s() {
    let f = start(vec![Reply::Http(429, vec![("retry-after", "soon".into())], "{}".into()), ok_reply(GOOD)]);
    let (a, sleeps) = api(&f.url, Duration::from_secs(10));
    assert!(a.extract(&notes(), &cfg()).is_ok());
    assert_eq!(secs(&sleeps), vec![Duration::from_secs(10)]);
}

#[test]
fn retry_after_is_capped_at_60s() {
    let f = start(vec![Reply::Http(429, vec![("retry-after", "600".into())], "{}".into()), ok_reply(GOOD)]);
    let (a, sleeps) = api(&f.url, Duration::from_secs(10));
    assert!(a.extract(&notes(), &cfg()).is_ok());
    assert_eq!(secs(&sleeps), vec![Duration::from_secs(60)]);
}

#[test]
fn no_retry_on_401() {
    let f = start(vec![Reply::Http(401, vec![], "{}".into()), ok_reply(GOOD)]);
    let (a, sleeps) = api(&f.url, Duration::from_secs(10));
    match a.extract(&notes(), &cfg()) {
        Err(ExtractError::Api(m)) => assert_eq!(m, "http 401"),
        other => panic!("{other:?}"),
    }
    assert_eq!(f.seen.lock().unwrap().len(), 1);
    assert!(secs(&sleeps).is_empty());
}

#[test]
fn malformed_body_is_retried_then_invalid() {
    let f = start(vec![Reply::Http(200, vec![], "not json".into()), Reply::Http(200, vec![], "not json".into())]);
    let (a, sleeps) = api(&f.url, Duration::from_secs(10));
    assert!(matches!(a.extract(&notes(), &cfg()), Err(ExtractError::Invalid)));
    assert_eq!(f.seen.lock().unwrap().len(), 2);
    assert_eq!(secs(&sleeps), vec![Duration::from_secs(10)]);
}

#[test]
fn max_tokens_stop_is_invalid() {
    let body = serde_json::json!({"content": [{"type": "text", "text": GOOD}], "stop_reason": "max_tokens"}).to_string();
    let f = start(vec![Reply::Http(200, vec![], body.clone()), Reply::Http(200, vec![], body)]);
    let (a, _) = api(&f.url, Duration::from_secs(10));
    assert!(matches!(a.extract(&notes(), &cfg()), Err(ExtractError::Invalid)));
}

#[test]
fn timeout_is_per_attempt() {
    let f = start(vec![Reply::Stall, Reply::Stall]);
    let (a, _) = api(&f.url, Duration::from_millis(200));
    assert!(matches!(a.extract(&notes(), &cfg()), Err(ExtractError::Api(ref m)) if m == "timed out"));
    assert_eq!(f.seen.lock().unwrap().len(), 2);
}

#[test]
fn error_and_debug_never_contain_key_or_body() {
    let f = start(vec![
        Reply::Http(500, vec![], "SECRET-BODY".into()),
        Reply::Http(500, vec![], "SECRET-BODY".into()),
    ]);
    let (a, _) = api(&f.url, Duration::from_secs(10));
    let e = a.extract(&notes(), &cfg()).unwrap_err();
    for s in [format!("{e}"), format!("{e:?}"), format!("{a:?}")] {
        assert!(!s.contains("SECRET-BODY"), "{s}");
        assert!(!s.contains(KEY), "{s}");
    }
    assert!(matches!(e, ExtractError::Api(ref m) if m == "http 500"));
}

#[test]
fn network_error_is_generic() {
    // Port 1 (tcpmux) is not listened on; the connection is refused. The timeout is generous
    // because Windows can be slow to refuse. A refusal is a network error, never a Timeout.
    let (a, sleeps) = api("http://127.0.0.1:1/v1/messages", Duration::from_secs(30));
    match a.extract(&notes(), &cfg()) {
        Err(ExtractError::Api(m)) => assert_eq!(m, "network error"),
        other => panic!("{other:?}"),
    }
    assert_eq!(secs(&sleeps).len(), 1);
}

#[test]
fn key_with_invalid_header_characters_is_not_retried() {
    let (_, sleeps) = api("http://127.0.0.1:1/v1/messages", Duration::from_secs(5));
    let s = sleeps.clone();
    let sleep: Arc<dyn Fn(Duration) + Send + Sync> = Arc::new(move |d| s.lock().unwrap().push(d));
    let a = AnthropicApi::with("http://127.0.0.1:1/v1/messages".into(), "sk-ant-bad\nkey".into(), Duration::from_secs(5), sleep);
    match a.extract(&notes(), &cfg()) {
        Err(ExtractError::Api(m)) => assert_eq!(m, "invalid API key"),
        other => panic!("{other:?}"),
    }
    assert!(secs(&sleeps).is_empty());
}

/// Production calls the extractor from `spawn_blocking` inside a tokio runtime.
#[tokio::test]
async fn works_from_spawn_blocking() {
    let f = start(vec![ok_reply(GOOD)]);
    let (a, _) = api(&f.url, Duration::from_secs(10));
    let (n, c) = (notes(), cfg());
    let x = tokio::task::spawn_blocking(move || a.extract(&n, &c)).await.unwrap().unwrap();
    assert_eq!(x.action_items.len(), 1);
}
