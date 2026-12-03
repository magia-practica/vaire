//! Granola adapter, read through Granola's hosted MCP (`search_meetings`, `get_meetings`,
//! `get_meeting_transcript`). Replies are XML (search, get) and JSON (transcript); formats were
//! pinned against a live account with `vaire spike granola-shape` (names and structure only).
//!
//! Error contract: `Failed` is one meeting's problem (a tool error or malformed reply on that
//! meeting's own calls); `Unavailable` is source-wide (auth, transport, timeouts, rate limits that
//! outlast their retries, and anything that goes wrong while listing). Messages never carry
//! server-supplied text; tool error text is read only to decide (rate limit, pending).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, Utc};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, OnceCell, Semaphore};

use super::{Candidate, Fetched, Source, SourceError};
use crate::auth::granola::{self, GranolaDenied, GranolaReconnect};
use crate::mcp::{McpClient, McpError};
use crate::model::{Attendee, Signal, SourceName, Transcript};

/// Read-only tools. No write tool is ever reachable.
pub const GRANOLA_ALLOW: &[&str] = &["search_meetings", "get_meetings", "get_meeting_transcript"];
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CALLS: usize = 5;
const MAX_SEARCHES: usize = 2;
const BATCH: usize = 5;
const PAGE_LIMIT: u32 = 100;
const MAX_PAGES: usize = 200;
const MAX_TRANSCRIPT_PAGES: usize = 500;
const RATE_RETRIES: usize = 3;
const DEFAULT_RATE_WAIT: Duration = Duration::from_secs(30);
const MAX_RATE_WAIT: Duration = Duration::from_secs(120);

/// The seam tests inject: one tool call returning the concatenated text.
#[async_trait]
pub trait McpCall: Send + Sync {
    async fn call(&self, tool: &str, args: Value) -> Result<String, McpError>;
}

#[async_trait]
impl McpCall for McpClient {
    async fn call(&self, tool: &str, args: Value) -> Result<String, McpError> {
        McpClient::call(self, tool, args).await
    }
}

// ---------------------------------------------------------------------------------------------
// XML

/// A tiny element tree. Replies hold several top-level fragments, so parsing returns a pseudo-root.
#[derive(Debug, Default)]
struct Node {
    name: String,
    attrs: Vec<(String, String)>,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    fn find(&self, name: &str) -> Option<&Node> {
        self.children.iter().find_map(|c| if c.name == name { Some(c) } else { c.find(name) })
    }
    fn strings(&self, out: &mut Vec<String>) {
        out.extend(self.attrs.iter().map(|(_, v)| v.clone()));
        out.push(self.text.clone());
        for c in &self.children {
            c.strings(out);
        }
    }
}

fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "quot" => '"',
        "apos" => '\'',
        _ => return None,
    })
}

fn parse_xml(raw: &str) -> Result<Node, ()> {
    use quick_xml::events::{BytesStart, Event};
    fn open(e: &BytesStart) -> Result<Node, ()> {
        let mut node = Node { name: e.name().as_ref().to_string(), ..Node::default() };
        for a in e.attributes() {
            let a = a.map_err(|_| ())?;
            let value = a.normalized_value(quick_xml::XmlVersion::Implicit1_0).map(|v| v.into_owned()).unwrap_or_else(|_| a.value.to_string());
            node.attrs.push((a.key.as_ref().to_string(), value));
        }
        Ok(node)
    }
    let mut reader = quick_xml::Reader::from_str(raw);
    let mut stack = vec![Node::default()];
    loop {
        match reader.read_event().map_err(|_| ())? {
            Event::Start(e) => stack.push(open(&e)?),
            Event::Empty(e) => {
                let node = open(&e)?;
                stack.last_mut().ok_or(())?.children.push(node);
            }
            Event::End(_) => {
                let node = stack.pop().ok_or(())?;
                stack.last_mut().ok_or(())?.children.push(node);
            }
            Event::Text(t) => stack.last_mut().ok_or(())?.text.push_str(&t),
            Event::CData(t) => stack.last_mut().ok_or(())?.text.push_str(&t),
            Event::GeneralRef(r) => {
                let top = stack.last_mut().ok_or(())?;
                match r.resolve_char_ref() {
                    Ok(Some(c)) => top.text.push(c),
                    Ok(None) => match named_entity(&r) {
                        Some(c) => top.text.push(c),
                        None => {
                            top.text.push('&');
                            top.text.push_str(&r);
                            top.text.push(';');
                        }
                    },
                    Err(_) => return Err(()),
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err(());
    }
    stack.pop().ok_or(())
}

// ---------------------------------------------------------------------------------------------
// Parsed replies

#[derive(Debug, Clone, PartialEq)]
struct Participant {
    name: Option<String>,
    email: Option<String>,
    /// Marked `(note creator)`.
    creator: bool,
}

/// Splits on commas that are not inside parentheses.
fn split_top_level(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0i32, 0usize);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// One participant entry: `email`, `Name`, `Name (email)` or `Name (note creator) from Org (email)`.
fn parse_participant(token: &str) -> Option<Participant> {
    let tok = token.trim();
    if tok.is_empty() {
        return None;
    }
    let creator = tok.contains("(note creator)");
    let paren_email = tok.rfind('(').and_then(|open| {
        let inner = tok[open + 1..].strip_suffix(')')?;
        inner.contains('@').then(|| (open, inner.trim().to_string()))
    });
    let (head, email) = match paren_email {
        Some((open, email)) => (&tok[..open], Some(email)),
        None if tok.contains('@') && !tok.contains(char::is_whitespace) => ("", Some(tok.to_string())),
        None => (tok, None),
    };
    let head = if creator { head.split("(note creator)").next().unwrap_or("") } else { head };
    let name = Some(head.trim().to_string()).filter(|n| !n.is_empty());
    Some(Participant { name, email, creator })
}

fn parse_participants(text: &str) -> Vec<Participant> {
    split_top_level(text).into_iter().filter_map(parse_participant).collect()
}

fn parse_bool(v: Option<&str>) -> Option<bool> {
    match v? {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn parse_time(v: Option<&str>) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(v?).ok()
}

fn split_ids(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|x| !x.is_empty()).map(str::to_string)
}

#[derive(Debug)]
struct SearchMeeting {
    id: String,
    title: String,
    start: DateTime<FixedOffset>,
    updated_at: Option<DateTime<FixedOffset>>,
    organizer: Option<Participant>,
    captured_attr: Option<bool>,
    participants: Vec<Participant>,
}

#[derive(Debug, Default)]
struct SearchPage {
    meetings: Vec<SearchMeeting>,
    other_ids: HashMap<String, Vec<String>>,
    default_captured: Option<bool>,
    url_template: Option<String>,
    connected_email: Option<String>,
    next_cursor: Option<String>,
    /// `completion_status="incomplete"`, or `has_more` with no usable cursor: the listing cannot be continued.
    incomplete: bool,
}

fn parse_search(text: &str) -> Result<SearchPage, ()> {
    let root = parse_xml(text)?;
    let mut page = SearchPage::default();
    if let Some(p) = root.find("pagination") {
        if p.attr("completion_status") == Some("incomplete") {
            page.incomplete = true;
        }
        if p.attr("has_more") == Some("true") {
            match p.attr("next_cursor").filter(|c| !c.is_empty()) {
                Some(c) => page.next_cursor = Some(c.to_string()),
                None => page.incomplete = true,
            }
        }
    }
    if let Some(dups) = root.find("duplicate_recordings") {
        for m in dups.children.iter().filter(|c| c.name == "meeting") {
            if let (Some(id), Some(others)) = (m.attr("id"), m.attr("other_ids")) {
                page.other_ids.entry(id.to_string()).or_default().extend(split_ids(others));
            }
        }
    }
    let Some(data) = root.find("meetings_data") else { return Ok(page) };
    page.default_captured = data
        .attr("flag_defaults")
        .and_then(|f| f.split_whitespace().find_map(|t| t.strip_prefix("captured_by_me=")))
        .and_then(|v| parse_bool(Some(v)));
    page.url_template = data.attr("url_template").map(str::to_string);
    page.connected_email = data.attr("connected_user_email").map(str::to_string);
    for m in data.children.iter().filter(|c| c.name == "meeting") {
        let Some(id) = m.attr("id").filter(|i| !i.is_empty()) else { return Err(()) };
        if id.starts_with("evt_") {
            continue; // an upcoming-meeting ID is never a source ID
        }
        let start = parse_time(m.attr("meeting_at")).or_else(|| parse_time(m.attr("created_at"))).ok_or(())?;
        page.meetings.push(SearchMeeting {
            id: id.to_string(),
            title: m.attr("title").unwrap_or("").to_string(),
            start,
            updated_at: parse_time(m.attr("updated_at")),
            organizer: m.attr("organizer").and_then(parse_participant),
            captured_attr: parse_bool(m.attr("captured_by_me")),
            participants: m.child("known_participants").map(|k| parse_participants(&k.text)).unwrap_or_default(),
        });
    }
    Ok(page)
}

#[derive(Debug)]
struct Detail {
    id: String,
    end: Option<DateTime<FixedOffset>>,
    url: Option<String>,
    updated_at: Option<DateTime<FixedOffset>>,
    summary: String,
    private_notes: String,
    participants: Vec<Participant>,
}

#[derive(Debug, Default)]
struct GetReply {
    details: Vec<Detail>,
    omitted: HashSet<String>,
    connected_email: Option<String>,
}

/// Element text without the one newline the XML puts after the open tag and before the close tag.
/// Nothing else is touched: the rest is the note's own whitespace.
fn unframe(text: &str) -> String {
    let t = text.strip_prefix("\r\n").or_else(|| text.strip_prefix('\n')).unwrap_or(text);
    t.strip_suffix("\r\n").or_else(|| t.strip_suffix('\n')).unwrap_or(t).to_string()
}

fn parse_get(text: &str) -> Result<GetReply, ()> {
    let root = parse_xml(text)?;
    let mut reply = GetReply {
        connected_email: root.child("connected_user_email").map(|n| n.text.trim().to_string()).filter(|e| !e.is_empty()),
        ..GetReply::default()
    };
    if let Some(om) = root.find("omitted_meetings") {
        let mut strings = Vec::new();
        om.strings(&mut strings);
        reply.omitted = strings.iter().flat_map(|s| split_ids(s)).collect();
    }
    if let Some(data) = root.find("meetings_data") {
        for m in data.children.iter().filter(|c| c.name == "meeting") {
            let Some(id) = m.attr("id").filter(|i| !i.is_empty()) else { return Err(()) };
            reply.details.push(Detail {
                id: id.to_string(),
                end: parse_time(m.attr("ends_at")),
                url: m.attr("url").map(str::to_string),
                updated_at: parse_time(m.attr("updated_at")),
                summary: m.child("summary").map(|n| unframe(&n.text)).unwrap_or_default(),
                private_notes: m.child("private_notes").map(|n| unframe(&n.text)).unwrap_or_default(),
                participants: m.child("known_participants").map(|k| parse_participants(&k.text)).unwrap_or_default(),
            });
        }
    }
    Ok(reply)
}

/// Whether the note creator is the connected user, when both are known.
fn creator_is(participants: &[Participant], connected_email: Option<&str>) -> Option<bool> {
    let creator = participants.iter().find(|p| p.creator)?;
    let (a, b) = (creator.email.as_deref()?, connected_email?);
    Some(a.eq_ignore_ascii_case(b))
}

fn to_attendees(people: impl IntoIterator<Item = Participant>) -> Vec<Attendee> {
    let mut out: Vec<Attendee> = Vec::new();
    for p in people {
        let same = |a: &Attendee| match (&a.email, &p.email) {
            (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
            (None, None) => a.name.is_some() && a.name.as_deref().map(str::to_lowercase) == p.name.as_deref().map(str::to_lowercase),
            _ => false,
        };
        match out.iter_mut().find(|a| same(a)) {
            Some(existing) => {
                if existing.name.is_none() {
                    existing.name = p.name;
                }
            }
            None => out.push(Attendee { name: p.name, email: p.email, response: None }),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Transcript text

fn speaker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\[[^\]\n]*\]\s+([^:\n(]+?)(?:\s*\(([^)\n]*)\))?:[ \t]*(.*)$").expect("regex"))
}

fn mic_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^(?:\[[^\]\n]*\]\s+)?Microphone(?:\s*\([^)\n]*\))?:[ \t]*(\S.*)$").expect("regex"))
}

/// Names that label transcript lines: the parenthesised name of `System audio (Name)`, or the
/// label itself when it is neither `Microphone` nor `System audio`.
fn speaker_names(transcript: &str) -> Vec<String> {
    speaker_re()
        .captures_iter(transcript)
        .filter_map(|c| {
            let label = c.get(1)?.as_str().trim();
            match (label, c.get(2)) {
                ("Microphone", _) => None,
                ("System audio", Some(who)) => Some(who.as_str().trim().to_string()),
                ("System audio", None) => None,
                (other, _) => Some(other.to_string()),
            }
        })
        .collect()
}

/// Non-empty `Microphone` lines.
pub fn microphone_lines(transcript: &str) -> usize {
    mic_re().find_iter(transcript).count()
}

fn has_mic_speech(transcript: &str) -> bool {
    mic_re().is_match(transcript)
}

/// Length in the unit Granola counts: Unicode scalar values (pinned by `vaire spike granola-adapter`).
pub fn transcript_len(text: &str) -> usize {
    text.chars().count()
}

// ---------------------------------------------------------------------------------------------
// Source

/// A call failure before it is mapped to a `SourceError` (scope decides how a tool error is read).
enum Fail {
    /// The tool reported an error; the text is for decisions only.
    Tool(String),
    Down(SourceError),
    RateLimited(Duration),
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Source,
    Meeting,
}

fn bad(scope: Scope, what: &str) -> SourceError {
    match scope {
        Scope::Meeting => SourceError::Failed(format!("granola {what}")),
        Scope::Source => SourceError::Unavailable(format!("granola {what}")),
    }
}

fn finish(tool: &str, scope: Scope, fail: Fail) -> SourceError {
    match fail {
        Fail::Down(e) => e,
        Fail::Tool(_) => bad(scope, &format!("tool error: {tool}")),
        Fail::RateLimited(_) => SourceError::Unavailable("granola rate limit".into()),
    }
}

fn token_err(e: anyhow::Error) -> SourceError {
    let m = if e.is::<GranolaReconnect>() {
        "granola session expired; sign in again"
    } else if e.is::<GranolaDenied>() {
        "granola denied access"
    } else {
        "granola token unavailable"
    };
    SourceError::Unavailable(m.into())
}

fn rate_wait_from(text: &str) -> Option<Duration> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)(\d+)\s*(?:s\b|secs?\b|seconds?\b)").expect("regex"));
    let n: u64 = re.captures(text)?.get(1)?.as_str().parse().ok()?;
    Some(Duration::from_secs(n).min(MAX_RATE_WAIT))
}

fn is_rate_limit_error(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("rate_limit") || t.contains("rate limit")
}

/// A successful reply that is really an error envelope. Only short, error-shaped bodies count, so
/// spoken words in a transcript can never look like a rate limit.
fn is_rate_limit_body(text: &str) -> bool {
    let t = text.trim_start();
    text.len() < 1000 && (t.starts_with("<error") || t.starts_with("{\"error")) && is_rate_limit_error(text)
}

pub struct GranolaSource {
    client: OnceCell<Arc<dyn McpCall>>,
    owner_name: String,
    owner_emails: Vec<String>,
    calls: Semaphore,
    searches: Semaphore,
    /// Rate-limit retries run one at a time.
    retry: Mutex<()>,
    connect_timeout: Duration,
    call_timeout: Duration,
    rate_wait: Option<Duration>,
}

impl GranolaSource {
    /// Connects lazily to Granola's hosted MCP with the stored sign-in.
    pub fn new(owner_name: String, owner_emails: Vec<String>) -> Self {
        Self {
            client: OnceCell::new(),
            owner_name,
            owner_emails,
            calls: Semaphore::new(MAX_CALLS),
            searches: Semaphore::new(MAX_SEARCHES),
            retry: Mutex::new(()),
            connect_timeout: CONNECT_TIMEOUT,
            call_timeout: CALL_TIMEOUT,
            rate_wait: None,
        }
    }

    /// Uses `client` instead of connecting (tests).
    pub fn with_client(client: Arc<dyn McpCall>, owner_name: String, owner_emails: Vec<String>) -> Self {
        let mut s = Self::new(owner_name, owner_emails);
        s.client = OnceCell::new_with(Some(client));
        s
    }

    /// Overrides the connect and per-call timeouts.
    pub fn with_timeouts(mut self, connect: Duration, call: Duration) -> Self {
        self.connect_timeout = connect;
        self.call_timeout = call;
        self
    }

    /// Fixes the wait before a rate-limit retry (otherwise the tool's instruction, default 30 s).
    pub fn with_rate_wait(mut self, wait: Duration) -> Self {
        self.rate_wait = Some(wait);
        self
    }

    async fn client(&self) -> Result<Arc<dyn McpCall>, SourceError> {
        self.client
            .get_or_try_init(|| async {
                let token = granola::access_token().await.map_err(token_err)?;
                let connect = McpClient::connect_http(granola::RESOURCE, token, GRANOLA_ALLOW);
                match tokio::time::timeout(self.connect_timeout, connect).await {
                    Err(_) => Err(SourceError::Unavailable("granola timed out".into())),
                    Ok(Err(McpError::Forbidden)) => Err(SourceError::Unavailable("granola denied access".into())),
                    Ok(Err(McpError::Transport(m))) => Err(SourceError::Unavailable(format!("granola connect: {m}"))),
                    Ok(Err(_)) => Err(SourceError::Unavailable("granola connect failed".into())),
                    Ok(Ok(c)) => Ok(Arc::new(c) as Arc<dyn McpCall>),
                }
            })
            .await
            .cloned()
    }

    /// One attempt: holds a call permit (and a search permit first, for searches) for its duration.
    async fn once(&self, client: &Arc<dyn McpCall>, tool: &str, args: &Value) -> Result<String, Fail> {
        let _search = if tool == "search_meetings" { Some(self.searches.acquire().await) } else { None };
        let _permit = self.calls.acquire().await;
        let result = match tokio::time::timeout(self.call_timeout, client.call(tool, args.clone())).await {
            Err(_) => return Err(Fail::Down(SourceError::Unavailable("granola timed out".into()))),
            Ok(r) => r,
        };
        let wait = |text: &str| self.rate_wait.or_else(|| rate_wait_from(text)).unwrap_or(DEFAULT_RATE_WAIT);
        match result {
            Ok(text) if is_rate_limit_body(&text) => Err(Fail::RateLimited(wait(&text))),
            Ok(text) => Ok(text),
            Err(McpError::Tool(text)) if is_rate_limit_error(&text) => Err(Fail::RateLimited(wait(&text))),
            Err(McpError::Tool(text)) => Err(Fail::Tool(text)),
            Err(McpError::Transport(m)) => Err(Fail::Down(SourceError::Unavailable(format!("granola {tool}: {m}")))),
            Err(McpError::Forbidden) => Err(Fail::Down(SourceError::Unavailable("granola denied access".into()))),
            Err(McpError::NotAllowed) => Err(Fail::Down(SourceError::Unavailable(format!("granola {tool}: not allowed")))),
        }
    }

    /// A call with rate-limit handling: wait as told, retry that call alone, at most three times.
    async fn attempt(&self, client: &Arc<dyn McpCall>, tool: &str, args: Value) -> Result<String, Fail> {
        let mut wait = match self.once(client, tool, &args).await {
            Err(Fail::RateLimited(w)) => w,
            other => return other,
        };
        let _alone = self.retry.lock().await;
        for _ in 0..RATE_RETRIES {
            tokio::time::sleep(wait).await;
            match self.once(client, tool, &args).await {
                Err(Fail::RateLimited(w)) => wait = w,
                other => return other,
            }
        }
        Err(Fail::Down(SourceError::Unavailable("granola rate limit".into())))
    }

    async fn text(&self, client: &Arc<dyn McpCall>, tool: &str, args: Value, scope: Scope) -> Result<String, SourceError> {
        self.attempt(client, tool, args).await.map_err(|f| finish(tool, scope, f))
    }

    /// `get_meetings` for `ids`, five per call, re-requesting every omitted meeting until none remain.
    /// IDs the tool reports as missing or inaccessible are simply absent from the result.
    async fn get_details(
        &self,
        client: &Arc<dyn McpCall>,
        ids: &[String],
        scope: Scope,
    ) -> Result<(Vec<Detail>, Option<String>), SourceError> {
        let mut pending: Vec<String> = ids.to_vec();
        let (mut details, mut connected) = (Vec::new(), None);
        let mut rounds = 0usize;
        while !pending.is_empty() {
            rounds += 1;
            if rounds > ids.len() + 3 {
                return Err(bad(scope, "get_meetings made no progress"));
            }
            let take = pending.len().min(BATCH);
            let batch: Vec<String> = pending.drain(..take).collect();
            let text = self.text(client, "get_meetings", json!({ "meeting_ids": batch }), scope).await?;
            let reply = parse_get(&text).map_err(|_| bad(scope, "get_meetings: malformed response"))?;
            connected = connected.or(reply.connected_email);
            let got: HashSet<&str> = reply.details.iter().map(|d| d.id.as_str()).collect();
            let again: Vec<String> =
                batch.iter().filter(|i| !got.contains(i.as_str()) && reply.omitted.contains(*i)).cloned().collect();
            if again.len() == batch.len() {
                return Err(bad(scope, "get_meetings made no progress"));
            }
            pending.splice(0..0, again);
            details.extend(reply.details);
        }
        Ok((details, connected))
    }

    fn owner_listed(&self, attendees: &[Attendee], speakers: &[String]) -> bool {
        let name = self.owner_name.trim().to_lowercase();
        let is_name = |n: &str| !name.is_empty() && n.trim().to_lowercase() == name;
        attendees.iter().any(|a| {
            a.email.as_deref().is_some_and(|e| self.owner_emails.iter().any(|o| o.trim().eq_ignore_ascii_case(e.trim())))
                || a.name.as_deref().is_some_and(is_name)
        }) || speakers.iter().any(|s| is_name(s))
    }

    /// Reads the whole transcript once. `Ok((text, total))`; a length that disagrees with `total` is
    /// reported by the caller.
    async fn read_transcript_once(&self, client: &Arc<dyn McpCall>, id: &str) -> Result<TranscriptRead, SourceError> {
        let (mut text, mut offset, mut total) = (String::new(), 0usize, None::<usize>);
        for page_no in 0..MAX_TRANSCRIPT_PAGES {
            let args = json!({ "meeting_id": id, "include_timestamps": true, "offset": offset });
            let raw = match self.attempt(client, "get_meeting_transcript", args).await {
                Ok(raw) => raw,
                Err(Fail::Tool(t)) if is_pending_text(&t) => return Ok(TranscriptRead::Pending),
                Err(f) => return Err(finish("get_meeting_transcript", Scope::Meeting, f)),
            };
            let v: Value = serde_json::from_str(&raw).map_err(|_| bad(Scope::Meeting, "transcript: malformed response"))?;
            let Some(page) = v["transcript"].as_str() else {
                if page_no > 0 {
                    return Ok(TranscriptRead::Mismatch { total: total.unwrap_or(0), text });
                }
                return Ok(if is_pending_text(&v["transcript_unavailable"].to_string()) {
                    TranscriptRead::Pending
                } else {
                    TranscriptRead::None
                });
            };
            let page_total = v["total_chars"].as_u64().map(|n| n as usize).ok_or_else(|| bad(Scope::Meeting, "transcript: no total_chars"))?;
            if total.is_some_and(|t| t != page_total) {
                return Ok(TranscriptRead::Mismatch { total: page_total, text });
            }
            total = Some(page_total);
            text.push_str(page);
            if v["truncated"].as_bool() != Some(true) {
                break;
            }
            match v["next_offset"].as_u64().map(|n| n as usize) {
                Some(next) if next > offset => offset = next,
                _ => return Ok(TranscriptRead::Mismatch { total: page_total, text }),
            }
        }
        let total = total.unwrap_or(0);
        if total == 0 && text.is_empty() {
            return Ok(TranscriptRead::None);
        }
        Ok(if transcript_len(&text) == total { TranscriptRead::Complete { total, text } } else { TranscriptRead::Mismatch { total, text } })
    }

    /// Reads the transcript; a length mismatch retries the whole read once.
    async fn read_transcript(&self, client: &Arc<dyn McpCall>, id: &str) -> Result<TranscriptRead, SourceError> {
        let first = self.read_transcript_once(client, id).await?;
        if !matches!(first, TranscriptRead::Mismatch { .. }) {
            return Ok(first);
        }
        self.read_transcript_once(client, id).await
    }
}

fn is_pending_text(text: &str) -> bool {
    text.contains("transcript_pending") || text.contains("not_happened_yet")
}

enum TranscriptRead {
    Complete { total: usize, text: String },
    /// The joined text never matched `total_chars`; `text` is kept only for attendance signals.
    Mismatch { total: usize, text: String },
    Pending,
    None,
}

fn compose_notes(summary: &str, private: &str) -> Option<String> {
    // "Empty" means all whitespace; the text that is kept is never trimmed.
    match (summary.trim().is_empty(), private.trim().is_empty()) {
        (true, true) => None,
        (false, true) => Some(summary.to_string()),
        (true, false) => Some(format!("### Private notes\n\n{private}")),
        (false, false) => Some(format!("{summary}\n\n### Private notes\n\n{private}")),
    }
}

#[async_trait]
impl Source for GranolaSource {
    fn name(&self) -> SourceName {
        SourceName::Granola
    }

    async fn list(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Candidate>, SourceError> {
        let client = self.client().await?;
        let mut meetings: Vec<SearchMeeting> = Vec::new();
        let mut other_ids: HashMap<String, Vec<String>> = HashMap::new();
        let (mut default_captured, mut template, mut connected) = (None, None, None);
        let mut cursor: Option<String> = None;
        let mut finished = false;
        for _ in 0..MAX_PAGES {
            // Never `attended_only` or `captured_by_me_only`: shared and unattended notes are wanted.
            let mut args = json!({ "from_date": from.to_rfc3339(), "to_date": to.to_rfc3339(), "limit": PAGE_LIMIT });
            if let Some(c) = &cursor {
                args["cursor"] = json!(c);
            }
            let text = self.text(&client, "search_meetings", args, Scope::Source).await?;
            let page = parse_search(&text).map_err(|_| bad(Scope::Source, "search_meetings: malformed response"))?;
            if page.incomplete {
                return Err(SourceError::Unavailable("granola search incomplete".into()));
            }
            default_captured = default_captured.or(page.default_captured);
            template = template.or(page.url_template);
            connected = connected.or(page.connected_email);
            for (k, v) in page.other_ids {
                other_ids.entry(k).or_default().extend(v);
            }
            for m in page.meetings {
                if !meetings.iter().any(|x| x.id == m.id) {
                    meetings.push(m);
                }
            }
            match page.next_cursor {
                Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                Some(_) => return Err(bad(Scope::Source, "search_meetings: cursor did not advance")),
                None => {
                    finished = true;
                    break;
                }
            }
        }
        if !finished {
            return Err(SourceError::Unavailable("granola search incomplete".into()));
        }

        // Duplicate captures need their own ownership check: the primary may be a colleague's note.
        let mut ids: Vec<String> = Vec::new();
        for id in meetings.iter().map(|m| &m.id).chain(other_ids.values().flatten()) {
            if !id.starts_with("evt_") && !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let (details, get_connected) = self.get_details(&client, &ids, Scope::Source).await?;
        let connected = connected.or(get_connected);
        let details: HashMap<&str, &Detail> = details.iter().map(|d| (d.id.as_str(), d)).collect();

        let mut out = Vec::with_capacity(meetings.len());
        for m in meetings {
            let mut group_ids = other_ids.remove(&m.id).unwrap_or_default();
            group_ids.retain(|d| !d.starts_with("evt_") && *d != m.id);
            group_ids.dedup();
            let primary_detail = details.get(m.id.as_str()).copied();
            // An explicit per-meeting flag wins, then who created the note, then the listing default.
            let primary_captured = m
                .captured_attr
                .or_else(|| primary_detail.and_then(|d| creator_is(&d.participants, connected.as_deref())))
                .or(default_captured);
            // Duplicates carry no search flag, only their note creator.
            let owners_duplicate = group_ids.iter().position(|d| {
                details.get(d.as_str()).and_then(|x| creator_is(&x.participants, connected.as_deref())) == Some(true)
            });
            let (id, other, detail, captured) = match owners_duplicate {
                Some(pos) if primary_captured != Some(true) => {
                    let promoted = group_ids.remove(pos);
                    group_ids.insert(0, m.id.clone());
                    let d = details.get(promoted.as_str()).copied();
                    (promoted, group_ids, d, Some(true))
                }
                Some(_) => (m.id.clone(), group_ids, primary_detail, Some(true)),
                None => (m.id.clone(), group_ids, primary_detail, primary_captured),
            };
            let link = detail
                .and_then(|d| d.url.clone())
                .or_else(|| template.as_ref().map(|t| t.replace("{id}", &id)));
            let people = m
                .participants
                .iter()
                .cloned()
                .chain(m.organizer.clone())
                .chain(primary_detail.into_iter().chain(detail).flat_map(|d| d.participants.iter().cloned()));
            out.push(Candidate {
                source: SourceName::Granola,
                id,
                other_ids: other,
                title: m.title,
                start: m.start,
                end: detail.and_then(|d| d.end).or_else(|| primary_detail.and_then(|d| d.end)),
                attendees: to_attendees(people),
                calendar_event_id: None,
                calendar_hint: None,
                calendar_link_absent: false,
                captured_by_me: captured,
                imported: false,
                link,
                updated_at: detail.and_then(|d| d.updated_at).or(m.updated_at),
            });
        }
        Ok(out)
    }

    async fn fetch(&self, c: &Candidate) -> Result<Fetched, SourceError> {
        let client = self.client().await?;
        let (details, connected) = self.get_details(&client, &[c.id.clone()], Scope::Meeting).await?;
        let detail = details.into_iter().find(|d| d.id == c.id).ok_or_else(|| bad(Scope::Meeting, "meeting not returned"))?;
        let notes = compose_notes(&detail.summary, &detail.private_notes);
        // `None` = ownership unknown: neither capture nor shared signals are emitted.
        let captured = c.captured_by_me.or_else(|| creator_is(&detail.participants, connected.as_deref()));
        let link = detail.url.clone().or_else(|| c.link.clone());

        let (transcript, seen_text) = match self.read_transcript(&client, &c.id).await? {
            TranscriptRead::Pending => return Err(SourceError::Pending),
            TranscriptRead::None => (None, String::new()),
            TranscriptRead::Complete { total, text } => (
                Some(Transcript { source: SourceName::Granola, text: Some(text.clone()), expected_chars: Some(total), link: link.clone() }),
                text,
            ),
            TranscriptRead::Mismatch { total, text } => (
                Some(Transcript { source: SourceName::Granola, text: None, expected_chars: Some(total), link: link.clone() }),
                text,
            ),
        };

        let participants = to_attendees(detail.participants);
        let mut signals = Vec::new();
        if captured == Some(true) {
            signals.push(Signal::GranolaCapturedByMe);
            if has_mic_speech(&seen_text) {
                signals.push(Signal::SpokeInTranscript);
            }
        } else if captured == Some(false) {
            let mut everyone = participants.clone();
            everyone.extend(c.attendees.iter().cloned());
            if !self.owner_listed(&everyone, &speaker_names(&seen_text)) {
                signals.push(Signal::SharedNotListed);
            }
        }

        let mut hash = Sha256::new();
        hash.update(notes.as_deref().unwrap_or("").as_bytes());
        hash.update([0u8]);
        match transcript.as_ref().and_then(|t| t.text.as_deref()) {
            Some(text) => hash.update(text.as_bytes()),
            // Linked transcript: its length is the only change signal we have.
            None => {
                if let Some(n) = transcript.as_ref().and_then(|t| t.expected_chars) {
                    hash.update(format!("chars={n}").as_bytes());
                }
            }
        }
        let content_hash = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();

        Ok(Fetched { notes, transcript, signals, participants, content_hash })
    }
}
