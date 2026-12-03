//! Claude Meetings, read from the inbox folder the sync step fills:
//! `inbox/claude-meetings/<notes_doc_uuid>.json` under the notes root.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, Utc};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{Candidate, Fetched, Source, SourceError};
use crate::model::{Attendee, Signal, SourceName, Transcript};

/// One inbox file, exactly as exported.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct InboxFile {
    pub project_uuid: String,
    pub notes_doc_uuid: String,
    pub calendar_event_id: Option<String>,
    pub title: String,
    pub start: DateTime<FixedOffset>,
    pub end: Option<DateTime<FixedOffset>>,
    pub state: String,
    pub attended: bool,
    pub summary: String,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub action_items: Vec<String>,
    pub meeting_url: Option<String>,
    #[serde(default)]
    pub attendees: Vec<InboxAttendee>,
    pub updated_at: Option<DateTime<FixedOffset>>,
    pub exported_at: DateTime<FixedOffset>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct InboxAttendee {
    pub name: Option<String>,
    pub email: Option<String>,
}

/// The parse error is content-free: serde's messages can quote the input.
pub fn parse_inbox_file(text: &str) -> Result<InboxFile, SourceError> {
    serde_json::from_str(text).map_err(|e| {
        SourceError::Failed(format!("claude meetings inbox file is malformed (line {}, column {})", e.line(), e.column()))
    })
}

pub struct ClaudeMeetingsInbox {
    dir: PathBuf,
}

impl ClaudeMeetingsInbox {
    pub fn new(notes_root: &Path) -> Self {
        ClaudeMeetingsInbox { dir: notes_root.join("inbox").join("claude-meetings") }
    }

    fn read(&self, path: &Path) -> Result<InboxFile, SourceError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| SourceError::Failed(format!("claude meetings inbox file unreadable: {:?}", e.kind())))?;
        let file = parse_inbox_file(&text)?;
        let stem = path.file_stem().and_then(|s| s.to_str());
        if stem != Some(file.notes_doc_uuid.as_str()) {
            return Err(SourceError::Failed("claude meetings inbox file name does not match its id".into()));
        }
        Ok(file)
    }
}

fn text(s: &Option<String>) -> Option<String> {
    s.as_ref().filter(|s| !s.is_empty()).cloned()
}

fn notes(f: &InboxFile) -> Option<String> {
    if f.state == "failed" || f.summary.trim().is_empty() {
        return None;
    }
    let mut out = f.summary.clone();
    for (heading, items) in [("Decisions", &f.decisions), ("Action items", &f.action_items)] {
        if !items.is_empty() {
            out.push_str(&format!("\n\n### {heading}\n\n"));
            out.push_str(&items.iter().map(|i| format!("- {i}")).collect::<Vec<_>>().join("\n"));
        }
    }
    Some(out)
}

#[async_trait]
impl Source for ClaudeMeetingsInbox {
    fn name(&self) -> SourceName {
        SourceName::ClaudeMeetings
    }

    async fn list(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Candidate>, SourceError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(SourceError::Unavailable(format!("claude meetings inbox unreadable: {:?}", e.kind()))),
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json") && p.is_file())
            .collect();
        paths.sort();
        let mut out = Vec::new();
        for path in paths {
            // A bad file is that meeting's problem: skipped here, and a fetch of it is `Failed`.
            let Ok(f) = self.read(&path) else { continue };
            let start = f.start.with_timezone(&Utc);
            if start < from || start > to {
                continue;
            }
            out.push(Candidate {
                source: SourceName::ClaudeMeetings,
                id: f.notes_doc_uuid.clone(),
                other_ids: Vec::new(),
                title: f.title.clone(),
                start: f.start,
                end: f.end,
                attendees: f.attendees.iter().map(attendee).collect(),
                calendar_event_id: text(&f.calendar_event_id),
                calendar_hint: None,
                calendar_link_absent: false,
                captured_by_me: None,
                imported: false,
                link: text(&f.meeting_url),
                updated_at: f.updated_at,
            });
        }
        Ok(out)
    }

    async fn fetch(&self, c: &Candidate) -> Result<Fetched, SourceError> {
        // The id names a file: never let it name a path.
        if c.id.is_empty() || c.id.contains(['/', '\\']) || c.id.starts_with('.') {
            return Err(SourceError::Failed("claude meetings id is not a valid file name".into()));
        }
        let f = self.read(&self.dir.join(format!("{}.json", c.id)))?;
        if matches!(f.state.as_str(), "live" | "provisional") {
            return Err(SourceError::Pending);
        }
        let notes = notes(&f);
        let link = text(&f.meeting_url);
        // Nothing to show without a link, so no transcript at all.
        let transcript = (f.state != "failed" && link.is_some()).then(|| Transcript {
            source: SourceName::ClaudeMeetings,
            text: None,
            expected_chars: None,
            link,
        });
        let mut hash = Sha256::new();
        hash.update(notes.as_deref().unwrap_or("").as_bytes());
        hash.update([0u8]);
        let content_hash = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Ok(Fetched {
            notes,
            transcript,
            signals: if f.attended { vec![Signal::ClaudeMeetingsAttended] } else { Vec::new() },
            participants: f.attendees.iter().map(attendee).collect(),
            content_hash,
        })
    }
}

fn attendee(a: &InboxAttendee) -> Attendee {
    Attendee { name: text(&a.name), email: text(&a.email), response: None }
}
