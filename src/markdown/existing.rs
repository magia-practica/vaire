//! Reads back what a previous render wrote: front matter, ticked action items,
//! marker-delimited notes/transcript sections, and the user's own notes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use serde_norway::{Mapping, Value};

use crate::items::normalize_task_text;
use crate::model::{ActionItem, Deadline, Decision, SourceName};

pub const MY_NOTES_HEADING: &str = "## My notes";
pub const END_MARKER: &str = "<!-- vaire:end -->";
pub const TRANSCRIPT_BEGIN: &str = "<!-- vaire:begin transcript -->";

pub fn notes_begin_marker(s: SourceName) -> String {
    format!("<!-- vaire:begin notes:{} -->", s.as_str())
}

static CHECKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[-*+]\s+\[[xX]\]\s").unwrap());
static DONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(✅\s*\d{4}-\d{2}-\d{2})").unwrap());
static TRANSCRIPT_HEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^## Transcript \(source: (.+)\)$").unwrap());

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExistingFile {
    pub front: Mapping,
    pub status: String,
    /// Normalised task text -> trailing `✅ date` (or empty), for ticked Action items.
    pub checked: BTreeMap<String, String>,
    pub my_notes: String,
    /// Exact bytes between a notes section's markers.
    pub notes: BTreeMap<SourceName, String>,
    /// Source (from the heading) and exact bytes between the transcript markers.
    pub transcript: Option<(SourceName, String)>,
    /// The front matter's `transcript` field (`verbatim` / `linked` / `none`).
    pub transcript_mode: Option<String>,
    /// A begin marker never closed before `## My notes` / EOF. That section was not
    /// recorded, so keeping sections from this file is refused.
    pub malformed: bool,
    /// Which of `## Action items`, `## Decisions` and `## Deadlines` the file has (outside any
    /// marked region and above `## My notes`). Off mode leaves a missing one out.
    pub list_headings: BTreeSet<String>,
}

fn bare(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn front_matter(lines: &[&str]) -> Mapping {
    if lines.first().map(|l| l.trim_end()) != Some("---") {
        return Mapping::new();
    }
    let Some(end) = (1..lines.len()).find(|i| lines[*i].trim_end() == "---") else {
        return Mapping::new();
    };
    match serde_norway::from_str::<Value>(&lines[1..end].concat()) {
        Ok(Value::Mapping(m)) => m,
        _ => Mapping::new(),
    }
}

fn status_of(front: &Mapping) -> String {
    match front.get("status") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

enum Region {
    Notes(Option<SourceName>),
    Transcript(Option<SourceName>),
}

pub fn parse_existing(text: &str) -> ExistingFile {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut my_idx = lines.len();
    let mut my_notes = String::new();
    if let Some(i) = (0..lines.len()).rev().find(|i| bare(lines[*i]) == MY_NOTES_HEADING) {
        my_idx = i;
        my_notes = lines[i + 1..].concat();
    }

    let mut checked = BTreeMap::new();
    let mut notes = BTreeMap::new();
    let mut transcript = None;
    let (mut in_actions, mut done) = (false, false);
    let mut region: Option<(Region, String)> = None;
    let mut list_headings = BTreeSet::new();

    for (i, line) in lines[..my_idx].iter().enumerate() {
        let b = bare(line);
        if region.is_some() {
            if b != END_MARKER {
                if let Some((_, content)) = region.as_mut() {
                    content.push_str(line);
                }
                continue;
            }
            match region.take() {
                Some((Region::Notes(Some(s)), content)) => {
                    notes.insert(s, content);
                }
                Some((Region::Transcript(Some(s)), content)) => transcript = Some((s, content)),
                _ => {}
            }
            continue;
        }
        if let Some(rest) = b.strip_prefix("<!-- vaire:begin ").and_then(|r| r.strip_suffix(" -->")) {
            let kind = if rest == "transcript" {
                let src = i
                    .checked_sub(1)
                    .and_then(|p| TRANSCRIPT_HEADING.captures(bare(lines[p])))
                    .and_then(|c| SourceName::parse(&c[1]));
                Some(Region::Transcript(src))
            } else {
                rest.strip_prefix("notes:").map(|n| Region::Notes(SourceName::parse(n)))
            };
            if let Some(kind) = kind {
                region = Some((kind, String::new()));
                continue;
            }
        }
        if b.starts_with("## ") {
            if matches!(b.trim(), "## Action items" | "## Decisions" | "## Deadlines") {
                list_headings.insert(b.trim().to_string());
            }
            if b.trim() == "## Action items" && !done {
                in_actions = true;
            } else if in_actions {
                in_actions = false;
                done = true;
            }
            continue;
        }
        if in_actions && CHECKED.is_match(b) {
            let suffix = DONE.find(b).map_or("", |m| m.as_str());
            checked.insert(normalize_task_text(b), suffix.to_string());
        }
    }

    let malformed = region.is_some();
    let front = front_matter(&lines);
    let transcript_mode = front.get("transcript").and_then(Value::as_str).map(str::to_string);
    ExistingFile {
        status: status_of(&front),
        front,
        checked,
        my_notes,
        notes,
        transcript,
        transcript_mode,
        malformed,
        list_headings,
    }
}

/// The action items, decisions and deadlines a previous render wrote, read back from the
/// generated `## Action items`, `## Decisions` and `## Deadlines` sections. Rendering them
/// again (with the same file as `existing`) gives the same lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExistingLists {
    pub action_items: Vec<ActionItem>,
    pub decisions: Vec<Decision>,
    pub deadlines: Vec<Deadline>,
}

static SOURCE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*`([a-z_]+(?:,[a-z_]+)*)`\s*$").unwrap());
static DONE_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*✅\s*\d{4}-\d{2}-\d{2}\s*$").unwrap());
static DUE_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*📅\s*(\d{4}-\d{2}-\d{2})\s*$").unwrap());
static OWNER_TAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r" — (?:owner: unassigned|\[\[([^\]]*)\]\])$").unwrap());
static ITEM_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^- (?:\[[ xX]\] )?").unwrap());
static DEADLINE_HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4}-\d{2}-\d{2}) — (.*)$").unwrap());

/// Strips a trailing source tag; the tag's sources, in order.
fn take_sources(s: &mut String) -> Vec<SourceName> {
    let Some(c) = SOURCE_TAG.captures(s) else { return Vec::new() };
    let names: Option<Vec<SourceName>> = c[1].split(',').map(SourceName::parse).collect();
    let Some(names) = names else { return Vec::new() };
    let start = c.get(0).unwrap().start();
    s.truncate(start);
    names
}

fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

fn action_item(line: &str) -> Option<ActionItem> {
    let rest = ITEM_MARK.find(line)?;
    let mut s = line[rest.end()..].to_string();
    let sources = take_sources(&mut s);
    if let Some(m) = DONE_TAIL.find(&s) {
        s.truncate(m.start());
    }
    let mut due = None;
    if let Some(c) = DUE_TAIL.captures(&s) {
        due = date(&c[1]);
        let start = c.get(0).unwrap().start();
        s.truncate(start);
    }
    let (mut owner_name, mut owner_email) = (None, None);
    if let Some(c) = OWNER_TAIL.captures(&s) {
        if let Some(o) = c.get(1).map(|m| m.as_str().to_string()) {
            if o.contains('@') && !o.contains(' ') {
                owner_email = Some(o);
            } else {
                owner_name = Some(o);
            }
        }
        let start = c.get(0).unwrap().start();
        s.truncate(start);
    }
    Some(ActionItem { text: s, owner_name, owner_email, due, sources })
}

pub fn parse_lists(text: &str) -> ExistingLists {
    let mut out = ExistingLists::default();
    let mut section: Option<&str> = None;
    let mut seen: Vec<&str> = Vec::new();
    for line in text.split_inclusive('\n').map(bare) {
        if line == MY_NOTES_HEADING || line.starts_with("<!-- vaire:begin ") {
            break;
        }
        if let Some(h) = line.strip_prefix("## ") {
            let h = h.trim();
            section = match h {
                "Action items" | "Decisions" | "Deadlines" if !seen.contains(&h) => {
                    seen.push(h);
                    Some(h)
                }
                _ => None,
            };
            continue;
        }
        let Some(sec) = section else { continue };
        if !line.starts_with("- ") {
            continue;
        }
        match sec {
            "Action items" => out.action_items.extend(action_item(line)),
            "Decisions" => {
                let mut s = line[2..].to_string();
                let sources = take_sources(&mut s);
                out.decisions.push(Decision { text: s, sources });
            }
            _ => {
                let mut s = line[2..].to_string();
                let sources = take_sources(&mut s);
                if let Some(c) = DEADLINE_HEAD.captures(&s) {
                    if let Some(d) = date(&c[1]) {
                        out.deadlines.push(Deadline { date: d, text: c[2].to_string(), sources });
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_read_back_from_generated_sections() {
        let text = "---\ntitle: x\n---\n## Action items\n\
            - [x] Send it — [[Test Owner]] 📅 2026-12-09 ✅ 2026-12-03 `granola`\n\
            - Ask a — b — [[pat@example.com]] `gemini,granola`\n\
            - Book a room — owner: unassigned\n\n\
            ## Decisions\n- Adopt plan B `granola`\n\n\
            ## Deadlines\n- 2026-12-15 — Ship v1 `yogurt`\n\n\
            ## Notes — Granola\n<!-- vaire:begin notes:granola -->\n## Decisions\n- not a list item\n<!-- vaire:end -->\n";
        let l = parse_lists(text);
        assert_eq!(l.action_items.len(), 3);
        let a = &l.action_items[0];
        assert_eq!((a.text.as_str(), a.owner_name.as_deref(), a.due), ("Send it", Some("Test Owner"), NaiveDate::from_ymd_opt(2026, 12, 9)));
        assert_eq!(a.sources, vec![SourceName::Granola]);
        let b = &l.action_items[1];
        assert_eq!((b.text.as_str(), b.owner_email.as_deref(), b.owner_name.as_deref()), ("Ask a — b", Some("pat@example.com"), None));
        assert_eq!(b.sources, vec![SourceName::Gemini, SourceName::Granola]);
        assert_eq!((l.action_items[2].text.as_str(), l.action_items[2].owner_name.as_deref()), ("Book a room", None));
        assert_eq!(l.decisions, vec![Decision { text: "Adopt plan B".into(), sources: vec![SourceName::Granola] }]);
        assert_eq!(l.deadlines.len(), 1);
        assert_eq!(l.deadlines[0].text, "Ship v1");
        assert!(parse_lists("## Action items\n_None recorded._\n").action_items.is_empty());
    }
}
