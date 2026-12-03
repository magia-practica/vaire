//! Yogurt adapter, read through its local `yogurt-mcp` helper.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{Candidate, Fetched, Source, SourceError};
use crate::mcp::{McpClient, McpError};
use crate::model::{Attendee, Signal, SourceName, Transcript};

pub const YOGURT_ALLOW: &[&str] = &["list_meetings", "get_meeting", "get_transcript"];
const PAGE: u64 = 100;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);

pub struct YogurtSource {
    program: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    connect_timeout: Duration,
    call_timeout: Duration,
}

/// Where Yogurt keeps `yogurt-mcp`, from its own source (`integrations/mcp/src/find.mjs`,
/// `app/src/main/mcp/paths.ts`): macOS inside the app bundle; Windows in the per-user install
/// folder (`resources/bin` of the NSIS install, default `%LOCALAPPDATA%\Programs\Yogurt`; a custom
/// install folder needs `mcp_path` config); Linux a copy the AppImage leaves in `~/.config/Yogurt/bin`.
pub fn default_mcp_path() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        Some(PathBuf::from("/Applications/Yogurt.app/Contents/Resources/bin/yogurt-mcp"))
    } else if cfg!(target_os = "windows") {
        Some(var("LOCALAPPDATA")?.join("Programs/Yogurt/resources/bin/yogurt-mcp.exe"))
    } else {
        let config = var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")))?;
        Some(config.join("Yogurt/bin/yogurt-mcp"))
    }
}

fn unavailable(e: impl std::fmt::Display) -> SourceError {
    SourceError::Unavailable(e.to_string())
}

fn timed_out() -> SourceError {
    SourceError::Unavailable("yogurt timed out".into())
}

/// Whether a call concerns one meeting (its problems are `Failed`) or the whole source (`Unavailable`).
#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Source,
    Meeting,
}

/// Tool error text comes from the server and may echo meeting content, so it is never copied.
/// A tool error on one meeting's call is that meeting's problem; transport problems never are.
fn mcp_err(what: &str, e: McpError, scope: Scope) -> SourceError {
    match e {
        McpError::Tool(_) if scope == Scope::Meeting => SourceError::Failed(format!("yogurt tool error: {what}")),
        McpError::Tool(_) => SourceError::Unavailable(format!("yogurt tool error: {what}")),
        McpError::Transport(m) => SourceError::Unavailable(format!("yogurt {what}: {m}")),
        other => SourceError::Unavailable(format!("yogurt {what}: {other}")),
    }
}

fn parse_time(v: &Value) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(v.as_str()?).ok()
}

fn attendees(v: &Value) -> Vec<Attendee> {
    let text = |x: &Value| x.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    v.as_array()
        .map(|a| a.iter().map(|p| Attendee { name: text(&p["name"]), email: text(&p["email"]), response: None }).collect())
        .unwrap_or_default()
}

impl YogurtSource {
    pub fn new(mcp_path: PathBuf) -> Self {
        Self::with_command(mcp_path, Vec::new(), Vec::new())
    }

    /// Like `new`, with arguments and environment for the helper process (tests use a fake).
    pub fn with_command(program: PathBuf, args: Vec<String>, env: Vec<(String, String)>) -> Self {
        Self { program, args, env, connect_timeout: CONNECT_TIMEOUT, call_timeout: CALL_TIMEOUT }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Overrides the connect and per-call timeouts (tests use short ones).
    pub fn with_timeouts(mut self, connect: Duration, call: Duration) -> Self {
        self.connect_timeout = connect;
        self.call_timeout = call;
        self
    }

    async fn connect(&self) -> Result<McpClient, SourceError> {
        let fut = McpClient::connect_stdio_with(&self.program, &self.args, &self.env, YOGURT_ALLOW);
        match tokio::time::timeout(self.connect_timeout, fut).await {
            Err(_) => Err(timed_out()),
            Ok(r) => r.map_err(|e| mcp_err("connect", e, Scope::Source)),
        }
    }

    /// One tool call, bounded by the call timeout. Errors never carry server-provided tool text.
    async fn text(&self, client: &McpClient, tool: &str, args: Value, scope: Scope) -> Result<String, SourceError> {
        match tokio::time::timeout(self.call_timeout, client.call(tool, args)).await {
            Err(_) => Err(timed_out()),
            Ok(r) => r.map_err(|e| mcp_err(tool, e, scope)),
        }
    }

    async fn json(&self, client: &McpClient, tool: &str, args: Value, scope: Scope) -> Result<Value, SourceError> {
        let text = self.text(client, tool, args, scope).await?;
        serde_json::from_str(&text).map_err(|_| {
            let m = format!("yogurt {tool}: malformed response");
            if scope == Scope::Meeting { SourceError::Failed(m) } else { SourceError::Unavailable(m) }
        })
    }
}

#[async_trait]
impl Source for YogurtSource {
    fn name(&self) -> SourceName {
        SourceName::Yogurt
    }

    async fn list(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Candidate>, SourceError> {
        let client = self.connect().await?;
        let mut out = Vec::new();
        let mut before: Option<String> = None;
        loop {
            let mut args = json!({ "limit": PAGE });
            if let Some(b) = &before {
                args["before"] = json!(b);
            }
            let page = self.json(&client, "list_meetings", args, Scope::Source).await?;
            let rows = page.as_array().ok_or_else(|| unavailable("list_meetings: not an array"))?;
            let Some(oldest) = rows.iter().filter_map(|r| r["start"].as_str()).min().map(str::to_string) else {
                break;
            };
            if before.as_deref().is_some_and(|b| oldest.as_str() >= b) {
                break; // no progress
            }
            for r in rows {
                let (Some(id), Some(start)) = (r["id"].as_str(), parse_time(&r["start"])) else { continue };
                let start_utc = start.with_timezone(&Utc);
                if start_utc < from || start_utc > to {
                    continue;
                }
                // The calendar link is only on the detail record.
                // A failed detail only costs the hint, not the meeting; it does not mean "no link".
                let (hint, link_absent) = match self.json(&client, "get_meeting", json!({ "id": id }), Scope::Source).await {
                    Ok(detail) => {
                        let ev = &detail["calendar_event"];
                        let hint = parse_time(&ev["start"]).zip(ev["title"].as_str().map(str::to_string)).map(|(s, t)| (t, s));
                        // Only an explicit null means "no link"; a missing key or a non-object reply says nothing.
                        (hint, detail.get("calendar_event").is_some_and(Value::is_null))
                    }
                    Err(_) => (None, false),
                };
                out.push(Candidate {
                    source: SourceName::Yogurt,
                    id: id.to_string(),
                    other_ids: Vec::new(),
                    title: r["title"].as_str().unwrap_or("").to_string(),
                    start,
                    end: parse_time(&r["end"]),
                    attendees: attendees(&r["attendees"]),
                    calendar_event_id: None,
                    calendar_hint: hint,
                    calendar_link_absent: link_absent,
                    captured_by_me: None,
                    imported: r["imported"].as_bool() == Some(true),
                    link: None,
                    updated_at: None,
                });
            }
            let oldest_utc = DateTime::parse_from_rfc3339(&oldest).map(|d| d.with_timezone(&Utc)).ok();
            if oldest_utc.is_some_and(|o| o < from) {
                break;
            }
            before = Some(oldest);
        }
        out.sort_by(|a, b| b.start.cmp(&a.start));
        Ok(out)
    }

    async fn fetch(&self, c: &Candidate) -> Result<Fetched, SourceError> {
        let client = self.connect().await?;
        let detail = self.json(&client, "get_meeting", json!({ "id": c.id }), Scope::Meeting).await?;
        let summary = detail["summary"].as_str().unwrap_or("");
        let mine = detail["myNotes"].as_str().unwrap_or("");
        let mut notes = summary.to_string();
        if !mine.is_empty() {
            if !notes.is_empty() {
                notes.push_str("\n\n");
            }
            notes.push_str("### My notes (Yogurt)\n\n");
            notes.push_str(mine);
        }
        let notes = (!notes.is_empty()).then_some(notes);

        let text = self.text(&client, "get_transcript", json!({ "id": c.id, "format": "text" }), Scope::Meeting).await?;
        // The signal is optional: a failed or malformed `lines` read means no signal, not no fetch.
        let spoke = match self.json(&client, "get_transcript", json!({ "id": c.id, "format": "lines" }), Scope::Meeting).await {
            Ok(lines) => lines.as_array().is_some_and(|l| l.iter().any(|x| x["is_me"].as_bool() == Some(true))),
            Err(_) => false,
        };

        let mut hash = Sha256::new();
        hash.update(notes.as_deref().unwrap_or("").as_bytes());
        hash.update([0u8]);
        hash.update(text.as_bytes());
        let content_hash = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();

        Ok(Fetched {
            notes,
            transcript: (!text.is_empty()).then(|| Transcript {
                source: SourceName::Yogurt,
                text: Some(text),
                expected_chars: None,
                link: None,
            }),
            signals: if spoke { vec![Signal::SpokeInTranscript] } else { Vec::new() },
            participants: attendees(&detail["attendees"]),
            content_hash,
        })
    }
}
