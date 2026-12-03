//! Renders one meeting to markdown (port of `vaire/render.py`).

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, FixedOffset, SecondsFormat};
use serde_norway::Value;

use crate::attendance::{attendance_callout, resolve_attendance, Attended};
use crate::config::{Config, ExtractionMode};
use crate::items::{is_owner, merge_action_items, merge_deadlines, merge_decisions, normalize_task_text};
use crate::markdown::demote::demote_headings;
use crate::markdown::existing::{notes_begin_marker, ExistingFile, END_MARKER, MY_NOTES_HEADING, TRANSCRIPT_BEGIN};
use crate::markdown::frontmatter::{FrontMatter, Person};
use crate::model::{ActionItem, Attendee, Meeting, SourceName, SourceStatus, Transcript};

const NONE_RECORDED: &str = "_None recorded._";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RenderError {
    #[error("{key}: keep requested for notes section {section:?} but the existing file has no such section")]
    MissingNotes { key: String, section: String },
    #[error("{key}: keep requested for the transcript section but the existing file has no transcript section")]
    MissingTranscript { key: String },
    #[error("{key}: content of section {section:?} contains a line equal to the end marker")]
    MarkerCollision { key: String, section: String },
    #[error("{key}: cannot keep sections from an existing file with an unclosed section marker")]
    MalformedExisting { key: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Open,
    Final,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Final => "final",
        }
    }
}

/// The time rule only: final once `finalize_after_hours` have passed since the end.
pub fn meeting_status(m: &Meeting, cfg: &Config, now: DateTime<FixedOffset>) -> Status {
    if now - m.end >= Duration::hours(cfg.finalize_after_hours as i64) {
        Status::Final
    } else {
        Status::Open
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Verbatim,
    Linked,
    None,
}

impl Disposition {
    fn as_str(&self) -> &'static str {
        match self {
            Disposition::Verbatim => "verbatim",
            Disposition::Linked => "linked",
            Disposition::None => "none",
        }
    }
}

/// Text is copied verbatim unless the source reported a character count that the
/// text does not match. No text means the transcript is only linked.
pub fn transcript_disposition(t: Option<&Transcript>) -> Disposition {
    let Some(t) = t else { return Disposition::None };
    match (&t.text, t.expected_chars) {
        (None, _) => Disposition::Linked,
        (Some(text), Some(n)) if text.chars().count() != n => Disposition::Linked,
        _ => Disposition::Verbatim,
    }
}

fn person(a: &Attendee, participants: &[Attendee]) -> Person {
    let name = a.name.clone().or_else(|| {
        let email = a.email.as_deref()?.to_lowercase();
        participants
            .iter()
            .find(|p| p.email.as_deref().map(str::to_lowercase).as_deref() == Some(email.as_str()))
            .and_then(|p| p.name.clone())
    });
    Person {
        link: name.as_deref().filter(|n| !n.is_empty()).map(|n| format!("[[{n}]]")),
        name,
        email: a.email.clone(),
        response: a.response.clone(),
    }
}

fn tags(m: &Meeting, attended: Attended) -> Vec<String> {
    let mut tags = vec!["meeting".to_string()];
    if m.unscheduled {
        tags.push("unscheduled".into());
    }
    if attended == Attended::No {
        tags.push("not-present".into());
    }
    tags
}

fn status_str(s: SourceStatus) -> &'static str {
    match s {
        SourceStatus::Ok => "ok",
        SourceStatus::NoNotes => "no_notes",
        SourceStatus::Unavailable => "unavailable",
        SourceStatus::NotInstalled => "not_installed",
    }
}

fn previous(old: &serde_norway::Mapping, field: &str, s: SourceName) -> Option<String> {
    old.get(field)?.as_mapping()?.get(s.as_str())?.as_str().map(str::to_string)
}

/// For each source, the staged value, or the existing file's value when the source
/// section is kept and nothing was staged. An unchecked source is `null`.
fn per_source(
    m: &Meeting,
    old: &serde_norway::Mapping,
    field: &str,
    staged: impl Fn(SourceName) -> Option<Option<String>>,
) -> Vec<(String, Option<String>)> {
    SourceName::ALL
        .iter()
        .map(|&s| {
            let fresh = staged(s);
            let v = match fresh {
                Some(v) => v,
                None if m.keep_notes.contains(&s) => previous(old, field, s),
                None => None,
            };
            (s.as_str().to_string(), v)
        })
        .collect()
}

fn tag(sources: &[SourceName]) -> String {
    if sources.is_empty() {
        String::new()
    } else {
        let names: Vec<&str> = sources.iter().map(|s| s.as_str()).collect();
        format!(" `{}`", names.join(","))
    }
}

fn action_line(item: &ActionItem, cfg: &Config, existing: Option<&ExistingFile>) -> String {
    let owner = item
        .owner_name
        .as_deref()
        .filter(|n| !n.is_empty())
        .or(item.owner_email.as_deref().filter(|e| !e.is_empty()));
    let mut line = item.text.trim().to_string();
    match owner {
        Some(o) => line.push_str(&format!(" — [[{o}]]")),
        None => line.push_str(" — owner: unassigned"),
    }
    if let Some(due) = item.due {
        line.push_str(&format!(" 📅 {}", due.format("%Y-%m-%d")));
    }
    let mut box_ = "- ";
    if is_owner(item, cfg) {
        match existing.and_then(|e| e.checked.get(&normalize_task_text(&item.text))) {
            Some(done) => {
                box_ = "- [x] ";
                if !done.is_empty() {
                    line.push(' ');
                    line.push_str(done);
                }
            }
            None => box_ = "- [ ] ",
        }
    }
    format!("{box_}{line}{}", tag(&item.sources))
}

fn section(heading: &str, content: &str) -> String {
    let nl = if content.ends_with('\n') { "" } else { "\n" };
    format!("{heading}\n{content}{nl}")
}

/// A heading, then the content between markers. Content is written as given, plus a
/// final newline when missing, so the end marker sits on its own line.
fn marked(key: &str, id: &str, heading: &str, begin: &str, content: &str) -> Result<String, RenderError> {
    if content.split('\n').any(|l| l.trim_end_matches('\r') == END_MARKER) {
        return Err(RenderError::MarkerCollision { key: key.into(), section: id.into() });
    }
    let nl = if content.is_empty() || content.ends_with('\n') { "" } else { "\n" };
    Ok(format!("{heading}\n{begin}\n{content}{nl}{END_MARKER}\n"))
}

fn iso(t: DateTime<FixedOffset>) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, false)
}

pub fn render_meeting(
    m: &Meeting,
    cfg: &Config,
    now: DateTime<FixedOffset>,
    existing: Option<&ExistingFile>,
) -> Result<String, RenderError> {
    render_meeting_with_status(m, cfg, now, existing, meeting_status(m, cfg, now))
}

/// Like [`render_meeting`], but the caller decides the `status` front matter value
/// (the writer also considers whether the sources were complete).
pub fn render_meeting_with_status(
    m: &Meeting,
    cfg: &Config,
    now: DateTime<FixedOffset>,
    existing: Option<&ExistingFile>,
    status: Status,
) -> Result<String, RenderError> {
    if existing.is_some_and(|e| e.malformed) && (m.keep_transcript || !m.keep_notes.is_empty()) {
        return Err(RenderError::MalformedExisting { key: m.key.clone() });
    }
    for s in &m.keep_notes {
        if !existing.is_some_and(|e| e.notes.contains_key(s)) {
            return Err(RenderError::MissingNotes { key: m.key.clone(), section: s.as_str().into() });
        }
    }
    if m.keep_transcript && !existing.is_some_and(|e| e.transcript.is_some()) {
        return Err(RenderError::MissingTranscript { key: m.key.clone() });
    }

    let (attended, evidence) = resolve_attendance(&m.signals, m.owner_response.as_deref());
    let disposition = transcript_disposition(m.transcript.as_ref());

    let mut parts: Vec<String> = Vec::new();
    if let Some(c) = attendance_callout(&cfg.owner_short_name(), attended, m.owner_response.as_deref(), &evidence) {
        parts.push(format!("{c}\n"));
    }
    let list = |lines: Vec<String>| if lines.is_empty() { NONE_RECORDED.to_string() } else { lines.join("\n") };
    // Off mode leaves out an empty list's section unless the file already has that heading.
    let off = cfg.extraction.mode == ExtractionMode::Off;
    let skip = |heading: &str, empty: bool| {
        off && empty && !existing.is_some_and(|e| e.list_headings.contains(heading))
    };
    let actions = merge_action_items(m.action_items.clone());
    if !skip("## Action items", actions.is_empty()) {
        parts.push(section("## Action items", &list(actions.iter().map(|i| action_line(i, cfg, existing)).collect())));
    }
    let decisions = merge_decisions(m.decisions.clone());
    if !skip("## Decisions", decisions.is_empty()) {
        parts.push(section(
            "## Decisions",
            &list(decisions.iter().map(|d| format!("- {}{}", d.text.trim(), tag(&d.sources))).collect()),
        ));
    }
    let mut deadlines = merge_deadlines(m.deadlines.clone());
    deadlines.sort_by_key(|d| d.date);
    if !skip("## Deadlines", deadlines.is_empty()) {
        parts.push(section(
            "## Deadlines",
            &list(
                deadlines
                    .iter()
                    .map(|d| format!("- {} — {}{}", d.date.format("%Y-%m-%d"), d.text.trim(), tag(&d.sources)))
                    .collect(),
            ),
        ));
    }

    for s in SourceName::ALL {
        let heading = format!("## Notes — {}", s.heading());
        let begin = notes_begin_marker(s);
        if let Some(fresh) = m.notes.get(&s) {
            parts.push(marked(&m.key, &format!("notes:{}", s.as_str()), &heading, &begin, &demote_headings(fresh))?);
        } else if m.keep_notes.contains(&s) {
            let kept = &existing.expect("checked above").notes[&s];
            parts.push(marked(&m.key, &format!("notes:{}", s.as_str()), &heading, &begin, kept)?);
        }
    }

    let old = existing.map(|e| e.front.clone()).unwrap_or_default();
    let mut has_transcript = m.transcript.is_some();
    let mut t_source: Option<String> = m.transcript.as_ref().map(|t| t.source.as_str().to_string());
    let mut disposition_str = disposition.as_str().to_string();
    if m.keep_transcript {
        let (kept_source, kept_text) = existing.and_then(|e| e.transcript.as_ref()).expect("checked above");
        has_transcript = old.get("has_transcript").and_then(Value::as_bool).unwrap_or(true);
        t_source = old
            .get("transcript_source")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| Some(kept_source.as_str().to_string()));
        disposition_str = old
            .get("transcript")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("linked")
            .to_string();
        parts.push(marked(
            &m.key,
            "transcript",
            &format!("## Transcript (source: {})", kept_source.as_str()),
            TRANSCRIPT_BEGIN,
            kept_text,
        )?);
    } else if let Some(t) = &m.transcript {
        let heading = format!("## Transcript (source: {})", t.source.as_str());
        let body = match (disposition, &t.text, &t.link) {
            (Disposition::Verbatim, Some(text), _) => text.clone(),
            (_, _, Some(link)) => format!("[Transcript in {}]({link})", t.source.as_str()),
            _ => format!("_Transcript available in {}; not copied._", t.source.as_str()),
        };
        parts.push(marked(&m.key, "transcript", &heading, TRANSCRIPT_BEGIN, &body)?);
    }

    let mut present: BTreeSet<SourceName> = m.notes.keys().chain(m.keep_notes.iter()).copied().collect();
    present.extend(t_source.as_deref().and_then(SourceName::parse));

    let tz = cfg.timezone;
    let fm = FrontMatter {
        title: m.title.clone(),
        date: m.start.with_timezone(&tz).date_naive(),
        start: iso(m.start),
        end: iso(m.end),
        duration_minutes: (m.end - m.start).num_seconds().div_euclid(60),
        timezone: tz.name().to_string(),
        organizer: m.organizer.as_ref().map(|a| person(a, &m.participants)),
        attendees: m.attendees.iter().map(|a| person(a, &m.participants)).collect(),
        owner_invited: m.owner_invited,
        owner_response: match m.owner_response.as_deref() {
            None | Some("needsAction") => "none".into(),
            Some(r) => r.into(),
        },
        owner_attended: match attended {
            Attended::Yes => Some(true),
            Attended::No => Some(false),
            Attended::Unknown => None,
        },
        attendance_evidence: evidence,
        meeting_link: m.meeting_link.clone(),
        calendar_event_id: m.calendar_event_id.clone(),
        unscheduled: m.unscheduled,
        sources: SourceName::ALL.iter().filter(|s| present.contains(s)).map(|s| s.as_str().to_string()).collect(),
        source_links: per_source(m, &old, "source_links", |s| m.source_links.get(&s).cloned()),
        source_status: per_source(m, &old, "source_status", |s| {
            m.source_status.get(&s).map(|st| Some(status_str(*st).to_string()))
        }),
        has_transcript,
        transcript: disposition_str,
        transcript_source: t_source,
        tags: tags(m, attended),
        status: status.as_str().to_string(),
        updated: iso(now),
    };

    let my_notes = existing.map_or("", |e| e.my_notes.as_str());
    Ok(format!("{}\n{}\n{MY_NOTES_HEADING}\n{my_notes}", fm.emit(), parts.join("\n")))
}
