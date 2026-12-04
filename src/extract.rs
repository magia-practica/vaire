//! Extract action items, decisions and deadlines from a meeting's notes by
//! running `claude -p` in an isolated child process.
//!
//! The notes are private. The child gets no tools, no hooks, plugins, skills
//! or MCP servers, no saved session, and an empty temp working directory. Its
//! output and errors are never logged: every error here is content-free.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::model::{ActionItem, Deadline, Decision, SourceName};

const PROMPT: &str = include_str!("extract_prompt.md");

/// Derived from the prompt text, so `input_hash` changes whenever the prompt does.
fn prompt_version() -> String {
    hex(&Sha256::digest(PROMPT.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
const TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Extraction {
    pub action_items: Vec<ActionItem>,
    pub decisions: Vec<Decision>,
    pub deadlines: Vec<Deadline>,
}

/// Errors carry no meeting content.
#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    #[error("could not start the extraction command")]
    Spawn,
    #[error("extraction command failed ({0})")]
    Failed(String),
    #[error("extraction command timed out")]
    Timeout,
    #[error("Anthropic API request failed ({0})")]
    Api(String),
    #[error("extraction returned invalid output")]
    Invalid,
}

pub trait Extractor {
    fn extract(&self, notes: &BTreeMap<SourceName, String>, cfg: &Config) -> Result<Extraction, ExtractError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeCli {
    pub command: String,
}

/// sha256 hex of the prompt version, the model, and each `source\0notes\0` in
/// `SourceName::ALL` order.
pub fn input_hash(notes: &BTreeMap<SourceName, String>, model: &str) -> String {
    let digests = notes.iter().map(|(s, t)| (*s, notes_digest(t))).collect();
    input_hash_from_digests(&digests, model)
}

/// sha256 hex of one source's notes text.
pub fn notes_digest(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

/// [`input_hash`] from per-source [`notes_digest`]s, so a section kept from the file can stand
/// in with the digest of the text it had when it was fetched.
pub fn input_hash_from_digests(digests: &BTreeMap<SourceName, String>, model: &str) -> String {
    let mut h = Sha256::new();
    h.update(prompt_version().as_bytes());
    h.update([0u8]);
    h.update(model.as_bytes());
    h.update([0u8]);
    for s in SourceName::ALL {
        if let Some(d) = digests.get(&s) {
            h.update(s.as_str().as_bytes());
            h.update([0u8]);
            h.update(d.as_bytes());
            h.update([0u8]);
        }
    }
    hex(&h.finalize())
}

/// The arguments, after the command. The prompt goes on stdin.
///
/// - `--tools ""`: no built-in tools.
/// - `--safe-mode`: no hooks, installed plugins, skills, CLAUDE.md or claude.ai
///   connectors, but OAuth login still works (`--bare` would drop it).
/// - `--strict-mcp-config` with an empty `--mcp-config`: no MCP servers.
/// - `--setting-sources ""`: no user, project or local settings.
/// - `--disable-slash-commands`: no skills or commands.
/// - `--no-session-persistence`: nothing is saved under `~/.claude/projects`.
pub fn claude_args(model: &str) -> Vec<String> {
    [
        "-p",
        "--output-format",
        "json",
        "--model",
        model,
        "--tools",
        "",
        "--safe-mode",
        "--strict-mcp-config",
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--setting-sources",
        "",
        "--disable-slash-commands",
        "--no-session-persistence",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub(crate) fn build_prompt(notes: &BTreeMap<SourceName, String>, cfg: &Config) -> String {
    let mut p = String::from(PROMPT);
    if !p.ends_with('\n') {
        p.push('\n');
    }
    p.push_str(&format!(
        "\nOwner: {} <{}>\n",
        cfg.owner_name,
        cfg.owner_emails.join(", ")
    ));
    for s in SourceName::ALL {
        if let Some(text) = notes.get(&s).filter(|t| !t.trim().is_empty()) {
            p.push_str(&format!("\n<notes source=\"{}\">\n{}\n</notes>\n", s.as_str(), xml_escape(text)));
        }
    }
    p
}

impl Extractor for ClaudeCli {
    fn extract(&self, notes: &BTreeMap<SourceName, String>, cfg: &Config) -> Result<Extraction, ExtractError> {
        self.extract_with_timeout(notes, cfg, TIMEOUT)
    }
}

impl ClaudeCli {
    fn extract_with_timeout(
        &self,
        notes: &BTreeMap<SourceName, String>,
        cfg: &Config,
        timeout: Duration,
    ) -> Result<Extraction, ExtractError> {
        if notes.values().all(|t| t.trim().is_empty()) {
            return Ok(Extraction::default());
        }
        let prompt = build_prompt(notes, cfg);
        let args = claude_args(&cfg.extraction.model);
        let mut last = ExtractError::Invalid;
        for _ in 0..2 {
            let attempt = run_child(&self.command, &args, &prompt, timeout)
                .and_then(|stdout| parse_output(&stdout, notes, cfg));
            match attempt {
                Ok(x) => return Ok(x),
                Err(ExtractError::Spawn) => return Err(ExtractError::Spawn),
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

/// Runs the child in a fresh empty temp dir and returns its stdout.
fn run_child(command: &str, args: &[String], prompt: &str, timeout: Duration) -> Result<String, ExtractError> {
    let cwd = tempfile::tempdir().map_err(|_| ExtractError::Spawn)?;
    let mut cmd = Command::new(command);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("OTEL_") {
            cmd.env_remove(k);
        }
    }
    // Own process group, so a timeout can kill the whole tree.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .args(args)
        .current_dir(cwd.path())
        // An inherited plugin dir from a parent Claude session would load plugins.
        .env_remove("CLAUDE_CODE_PLUGIN_DIRS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| ExtractError::Spawn)?;

    let mut stdin = child.stdin.take().expect("piped");
    let data = prompt.as_bytes().to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let mut out = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        buf
    });
    let mut err = child.stderr.take().expect("piped");
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err.read_to_end(&mut buf);
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if Instant::now() >= deadline => {
                kill_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                break Err(ExtractError::Timeout);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break Err(ExtractError::Failed("wait error".into())),
        }
    };
    // On timeout the pipes may be held open by the child's own children, so
    // the reader threads are left to finish on their own.
    let status = status?;
    let _ = writer.join();
    let stdout = reader.join().unwrap_or_default();
    let _ = err_reader.join();
    if !status.success() {
        return Err(ExtractError::Failed(format!("{status}")));
    }
    String::from_utf8(stdout).map_err(|_| ExtractError::Invalid)
}

/// SIGKILL the child's whole process group.
fn kill_group(pid: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    is_error: bool,
    result: Option<String>,
}

#[derive(Deserialize)]
struct RawOut {
    #[serde(default)]
    action_items: Vec<RawAction>,
    #[serde(default)]
    decisions: Vec<RawDecision>,
    #[serde(default)]
    deadlines: Vec<RawDeadline>,
}

#[derive(Deserialize)]
struct RawAction {
    text: String,
    owner_name: Option<String>,
    owner_email: Option<String>,
    due: Option<String>,
    sources: Vec<String>,
}

#[derive(Deserialize)]
struct RawDecision {
    text: String,
    sources: Vec<String>,
}

#[derive(Deserialize)]
struct RawDeadline {
    date: String,
    text: String,
    sources: Vec<String>,
}

fn strip_fence(s: &str) -> &str {
    let t = s.trim();
    let Some(rest) = t.strip_prefix("```") else { return t };
    let Some(body) = rest.strip_suffix("```") else { return t };
    match body.split_once('\n') {
        Some((_lang, inner)) => inner.trim(),
        None => body.trim(),
    }
}

fn parse_output(stdout: &str, notes: &BTreeMap<SourceName, String>, cfg: &Config) -> Result<Extraction, ExtractError> {
    let env: Envelope = serde_json::from_str(stdout).map_err(|_| ExtractError::Invalid)?;
    if env.is_error {
        return Err(ExtractError::Failed("error result".into()));
    }
    let result = env.result.ok_or(ExtractError::Invalid)?;
    parse_model_text(&result, notes, cfg)
}

/// Parses the model's reply text (optionally fenced JSON) into an [`Extraction`], checking that
/// every cited source is one of `notes`.
pub fn parse_model_text(text: &str, notes: &BTreeMap<SourceName, String>, cfg: &Config) -> Result<Extraction, ExtractError> {
    let raw: RawOut = serde_json::from_str(strip_fence(text)).map_err(|_| ExtractError::Invalid)?;

    let sources = |names: &[String]| -> Result<Vec<SourceName>, ExtractError> {
        let mut set = BTreeSet::new();
        for n in names {
            let s = SourceName::parse(n).ok_or(ExtractError::Invalid)?;
            if !notes.contains_key(&s) {
                return Err(ExtractError::Invalid);
            }
            set.insert(s);
        }
        if set.is_empty() {
            return Err(ExtractError::Invalid);
        }
        Ok(SourceName::ALL.into_iter().filter(|s| set.contains(s)).collect())
    };

    let mut out = Extraction::default();
    for a in raw.action_items {
        if a.text.trim().is_empty() {
            continue;
        }
        let sources = sources(&a.sources)?;
        let due = a.due.as_deref().map(parse_date).transpose()?;
        let (owner_name, owner_email) = normalize_owner(a.owner_name, a.owner_email, cfg);
        out.action_items.push(ActionItem { text: a.text, owner_name, owner_email, due, sources });
    }
    for d in raw.decisions {
        if d.text.trim().is_empty() {
            continue;
        }
        let sources = sources(&d.sources)?;
        out.decisions.push(Decision { text: d.text, sources });
    }
    for d in raw.deadlines {
        if d.text.trim().is_empty() {
            continue;
        }
        let sources = sources(&d.sources)?;
        let date = parse_date(&d.date)?;
        out.deadlines.push(Deadline { date, text: d.text, sources });
    }
    tidy_extraction(&mut out);
    Ok(out)
}

/// Item text on one line: each run of line breaks, with the spaces or tabs around it, becomes
/// one space. A rendered item is one line, and `parse_lists` reads it back from that line.
pub fn tidy_item_text(s: &str) -> String {
    static BREAKS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[ \t]*[\r\n]+[ \t]*").unwrap());
    BREAKS.replace_all(s, " ").into_owned()
}

/// Applies [`tidy_item_text`] to every item.
pub fn tidy_extraction(x: &mut Extraction) {
    for a in &mut x.action_items {
        a.text = tidy_item_text(&a.text);
    }
    for d in &mut x.decisions {
        d.text = tidy_item_text(&d.text);
    }
    for d in &mut x.deadlines {
        d.text = tidy_item_text(&d.text);
    }
}

fn parse_date(s: &str) -> Result<NaiveDate, ExtractError> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| ExtractError::Invalid)
}

/// An item owned by the meeting owner uses exactly `owner_name` and the first
/// of `owner_emails`.
fn normalize_owner(name: Option<String>, email: Option<String>, cfg: &Config) -> (Option<String>, Option<String>) {
    let is_owner = name.as_deref().is_some_and(|n| n.trim().eq_ignore_ascii_case(&cfg.owner_name))
        || email
            .as_deref()
            .is_some_and(|e| cfg.owner_emails.iter().any(|o| o.eq_ignore_ascii_case(e.trim())));
    if is_owner {
        (Some(cfg.owner_name.clone()), cfg.owner_emails.first().cloned())
    } else {
        (name, email)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_text_line_breaks_collapse_to_one_space() {
        assert_eq!(tidy_item_text("Do X \r\n\n  then Y\nand Z"), "Do X then Y and Z");
        assert_eq!(tidy_item_text("plain  text"), "plain  text");
        let out = r#"{"type":"result","is_error":false,"result":"{\"action_items\":[{\"text\":\"a\\nb\",\"owner_name\":null,\"owner_email\":null,\"due\":null,\"sources\":[\"granola\"]}],\"decisions\":[{\"text\":\"c\\r\\n d\",\"sources\":[\"granola\"]}],\"deadlines\":[]}"}"#;
        let notes = BTreeMap::from([(SourceName::Granola, "n".to_string())]);
        let cfg = crate::config::Config {
            notes_repo_path: "r".into(), notes_folder: "n".into(), owner_name: "O".into(), owner_emails: vec!["o@example.com".into()], owner_display_name: None,
            timezone: chrono_tz::UTC, backfill_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(), backfill_batch_size: 1,
            finalize_after_hours: 48, overlap_hours: 6, calendar: Default::default(), sources: Default::default(),
            extraction: Default::default(), google: Default::default(), schedule: Default::default(),
        };
        let x = parse_output(out, &notes, &cfg).unwrap();
        assert_eq!(x.action_items[0].text, "a b");
        assert_eq!(x.decisions[0].text, "c d");
    }

    // These tests run the script through /bin/sh rather than executing it
    // directly. Executing a file just written can fail with ETXTBSY on Linux
    // when another test thread forks while the write handle is still open.
    #[cfg(unix)]
    #[test]
    fn timeout_kills_child() {
        let d = tempfile::tempdir().unwrap();
        let script = d.path().join("slow");
        std::fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
        let started = Instant::now();
        let r = run_child("/bin/sh", &[script.to_str().unwrap().to_string()], "x", Duration::from_millis(300));
        assert!(matches!(r, Err(ExtractError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_whole_process_group() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("gpid");
        let script = d.path().join("shim");
        std::fs::write(
            &script,
            format!("#!/bin/sh\nsleep 30 &\necho $! > {}\nwait\n", pidfile.display()),
        )
        .unwrap();
        let r = run_child("/bin/sh", &[script.to_str().unwrap().to_string()], "x", Duration::from_millis(500));
        assert!(matches!(r, Err(ExtractError::Timeout)));
        let pid: i32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        let mut gone = false;
        for _ in 0..50 {
            let alive = Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().unwrap().success();
            if !alive {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(gone, "grandchild still running");
    }

    #[test]
    fn fence_stripping() {
        assert_eq!(strip_fence("```json\n{}\n```"), "{}");
        assert_eq!(strip_fence("{}"), "{}");
        assert_eq!(strip_fence("```{}```"), "{}");
    }
}
