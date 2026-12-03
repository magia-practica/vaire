//! Gemini adapter: "Notes by Gemini" Google Docs, read through Drive and Docs.
//!
//! The Markdown export of a doc holds every tab in one document, and it does NOT
//! contain the tab titles. The Docs API is used only for tab titles and order (to know
//! whether a `Transcript` tab exists); the boundary is found in the export (see
//! [`split_export`]).
//!
//! ## Split rule
//!
//! The Transcript tab starts with a heading line (`## **<Meeting title> \- Transcript**`)
//! followed by timestamp headings (`### **HH:MM:SS** {#HH:MM:SS}`, anchor optional). The split point is the start of
//! that heading line.
//! * Transcript = export bytes from the start of the heading line to the end, verbatim.
//! * Notes = export bytes before the heading, minus the run of newline characters that
//!   directly precedes it. Those separator newlines (the end of the last notes line and
//!   the blank line(s) before the heading) belong to neither side.
//! * With no boundary found (no Transcript tab and no transcript heading), notes are the
//!   whole export, untouched.
//!
//! Nothing inside either side is trimmed or normalised.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Candidate, Fetched, Source, SourceError};
use crate::auth::google::{AccessToken, Endpoints};
use crate::googleapi::{ApiError, GoogleHttp};
use crate::model::{Attendee, Signal, SourceName, Transcript};

const DOC_MIME: &str = "application/vnd.google-apps.document";
const SHORTCUT_MIME: &str = "application/vnd.google-apps.shortcut";
const PAGE: u32 = 100;
const MAX_PAGES: usize = 200;
const FILE_FIELDS: &str = "id,name,mimeType,modifiedTime,shortcutDetails(targetId,targetMimeType)";

pub struct GeminiSource {
    http: GoogleHttp,
    ep: Endpoints,
    tz: Tz,
    owner_name: String,
    owner_emails: Vec<String>,
    calendar_docs: Mutex<Vec<String>>,
}

/// UTC offset in seconds for a title's zone abbreviation.
fn abbreviation_offset(abbr: &str) -> Option<i32> {
    let hours = match abbr.to_ascii_uppercase().as_str() {
        "PST" => -8,
        "PDT" | "MST" => -7,
        "MDT" | "CST" => -6,
        "CDT" | "EST" => -5,
        "EDT" => -4,
        "GMT" | "UTC" => 0,
        "BST" | "CET" => 1,
        "CEST" => 2,
        _ => return None,
    };
    Some(hours * 3600)
}

/// `GMT+01:00`, `UTC-5`, `+0530`.
fn numeric_offset(zone: &str) -> Option<i32> {
    let re = Regex::new(r"^(?:GMT|UTC)?([+-])(\d{1,2})(?::?(\d{2}))?$").unwrap();
    let c = re.captures(zone)?;
    let secs = c[2].parse::<i32>().ok()? * 3600 + c.get(3).map_or(0, |m| m.as_str().parse::<i32>().unwrap_or(0)) * 60;
    Some(if &c[1] == "-" { -secs } else { secs })
}

/// Parses `<Title> - YYYY/MM/DD HH:MM <TZ> - Notes by Gemini` into the title and the start.
/// An unknown zone abbreviation falls back to `tz`.
pub fn parse_title(name: &str, tz: Tz) -> Option<(String, DateTime<FixedOffset>)> {
    let re = Regex::new(r"^(.*) - (\d{4})/(\d{2})/(\d{2}) (\d{2}):(\d{2}) (\S+) - Notes by Gemini\s*$").unwrap();
    let c = re.captures(name)?;
    let n = |i: usize| c[i].parse::<u32>().ok();
    let local: NaiveDateTime = NaiveDate::from_ymd_opt(c[2].parse().ok()?, n(3)?, n(4)?)?.and_hms_opt(n(5)?, n(6)?, 0)?;
    let zone = &c[7];
    let start = match abbreviation_offset(zone).or_else(|| numeric_offset(zone)) {
        Some(secs) => FixedOffset::east_opt(secs)?.from_local_datetime(&local).single()?,
        None => tz.from_local_datetime(&local).earliest()?.fixed_offset(),
    };
    Some((c[1].to_string(), start))
}

impl GeminiSource {
    pub fn new(auth: Arc<dyn AccessToken>, tz: Tz, owner_name: &str, owner_emails: &[String]) -> Self {
        Self {
            http: GoogleHttp::new(auth),
            ep: Endpoints::default(),
            tz,
            owner_name: owner_name.to_string(),
            owner_emails: owner_emails.to_vec(),
            calendar_docs: Mutex::new(Vec::new()),
        }
    }

    pub fn with_endpoints(mut self, ep: &Endpoints) -> Self {
        self.ep = ep.clone();
        self
    }

    /// Adds doc IDs taken from calendar attachments; the next `list` includes them.
    pub fn add_calendar_docs(&self, ids: impl IntoIterator<Item = String>) {
        let mut docs = self.calendar_docs.lock().unwrap();
        for id in ids {
            if !docs.contains(&id) {
                docs.push(id);
            }
        }
    }

    async fn list_rows(&self, from: DateTime<Utc>) -> Result<Vec<Value>, SourceError> {
        let url = format!("{}/files", self.ep.drive);
        let q = format!(
            "name contains 'Notes by Gemini' and (mimeType='{DOC_MIME}' or mimeType='{SHORTCUT_MIME}') and trashed=false and modifiedTime >= '{}'",
            from.format("%Y-%m-%dT%H:%M:%SZ")
        );
        let mut rows = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![
                ("q", q.clone()),
                ("corpora", "allDrives".to_string()),
                ("includeItemsFromAllDrives", "true".to_string()),
                ("supportsAllDrives", "true".to_string()),
                ("pageSize", PAGE.to_string()),
                ("fields", format!("nextPageToken,files({FILE_FIELDS})")),
            ];
            if let Some(t) = &token {
                query.push(("pageToken", t.clone()));
            }
            let page = self.http.get_json("drive files.list", &url, &query).await?;
            rows.extend(page["files"].as_array().cloned().unwrap_or_default());
            match page["nextPageToken"].as_str().filter(|s| !s.is_empty()) {
                Some(t) => token = Some(t.to_string()),
                None => return Ok(rows),
            }
        }
        Err(SourceError::Unavailable("google drive files.list: too many pages".into()))
    }

    /// The Markdown export (strict UTF-8) and the tab titles of a doc.
    pub async fn load_doc(&self, id: &str) -> Result<(String, Vec<String>), SourceError> {
        let export = self
            .http
            .get_bytes("drive files.export", &format!("{}/files/{id}/export", self.ep.drive), &[("mimeType", "text/markdown".to_string())])
            .await
            .map_err(ApiError::for_one_doc)?;
        let export = String::from_utf8(export)
            .map_err(|_| SourceError::Failed("google drive files.export: export is not valid UTF-8".into()))?;
        let doc = self
            .http
            .get_json("docs documents.get", &format!("{}/documents/{id}", self.ep.docs), &[("includeTabsContent", "true".to_string())])
            .await
            .map_err(ApiError::for_one_doc)?;
        Ok((export, tab_titles(&doc)))
    }

    async fn calendar_doc_row(&self, id: &str) -> Result<Option<Value>, SourceError> {
        let url = format!("{}/files/{id}", self.ep.drive);
        let query = [("fields", FILE_FIELDS.to_string()), ("supportsAllDrives", "true".to_string())];
        match self.http.get_json("drive files.get", &url, &query).await {
            Ok(v) => Ok(Some(v)),
            // Same boundary as a fetch: a problem with this one doc (gone, not shared) skips it;
            // source-wide trouble (auth, quota, outage) fails the list.
            Err(e) => match e.for_one_doc() {
                SourceError::Failed(_) => Ok(None),
                other => Err(other),
            },
        }
    }
}

/// The doc a row stands for: its own ID, or a shortcut's target. The flag says whether it was a shortcut.
fn target(row: &Value) -> Option<(String, bool)> {
    let shortcut = row["mimeType"] == SHORTCUT_MIME || row["shortcutDetails"].is_object();
    if shortcut {
        let d = &row["shortcutDetails"];
        // A shortcut to a PDF, folder, etc. has no doc to read.
        if d["targetMimeType"].as_str().is_some_and(|m| m != DOC_MIME) {
            return None;
        }
        let id = d["targetId"].as_str().or_else(|| d["targetFileId"].as_str())?;
        return Some((id.to_string(), true));
    }
    Some((row["id"].as_str()?.to_string(), false))
}

#[derive(Default)]
struct DocRows {
    seen: HashMap<String, usize>,
    rows: Vec<(String, String, Option<DateTime<FixedOffset>>)>,
}

impl DocRows {
    fn add(&mut self, row: &Value) {
        let Some((id, shortcut)) = target(row) else { return };
        let name = row["name"].as_str().unwrap_or("").to_string();
        // A shortcut's modifiedTime says nothing about its target.
        let updated = if shortcut { None } else { row["modifiedTime"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()) };
        match self.seen.get(&id) {
            Some(&i) => {
                if !shortcut && self.rows[i].2.is_none() {
                    self.rows[i].2 = updated;
                }
            }
            None => {
                self.seen.insert(id.clone(), self.rows.len());
                self.rows.push((id, name, updated));
            }
        }
    }
}

fn doc_link(id: &str) -> String {
    format!("https://docs.google.com/document/d/{id}")
}

#[async_trait]
impl Source for GeminiSource {
    fn name(&self) -> SourceName {
        SourceName::Gemini
    }

    fn add_calendar_docs(&self, ids: &[String]) {
        GeminiSource::add_calendar_docs(self, ids.iter().cloned())
    }

    async fn list(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Candidate>, SourceError> {
        // Rows de-duplicated by target ID. A real doc row beats a shortcut row.
        let mut docs = DocRows::default();
        for row in self.list_rows(from).await? {
            docs.add(&row);
        }
        let extra: Vec<String> = self.calendar_docs.lock().unwrap().clone();
        for id in &extra {
            if docs.seen.contains_key(id) {
                continue;
            }
            if let Some(row) = self.calendar_doc_row(id).await? {
                docs.add(&row);
            }
        }
        let docs = docs.rows;

        let mut out: Vec<Candidate> = docs
            .into_iter()
            .filter_map(|(id, name, updated_at)| {
                let (title, start) = parse_title(&name, self.tz)?;
                let utc = start.with_timezone(&Utc);
                (utc >= from && utc <= to).then(|| Candidate {
                    source: SourceName::Gemini,
                    link: Some(doc_link(&id)),
                    id,
                    other_ids: Vec::new(),
                    title,
                    start,
                    end: None,
                    attendees: Vec::new(),
                    calendar_event_id: None,
                    calendar_hint: None,
                    calendar_link_absent: false,
                    captured_by_me: None,
                    imported: false,
                    updated_at,
                })
            })
            .collect();
        out.sort_by(|a, b| b.start.cmp(&a.start));
        Ok(out)
    }

    async fn fetch(&self, c: &Candidate) -> Result<Fetched, SourceError> {
        let (export, titles) = self.load_doc(&c.id).await?;
        let has_transcript_tab = titles.iter().any(|t| t.trim().eq_ignore_ascii_case("transcript"));
        let split = split_export(&export, has_transcript_tab).ok_or_else(|| {
            SourceError::Failed("google docs: Transcript tab has no matching heading in the export".into())
        })?;

        if split.notes.contains("A summary wasn't produced") || split.notes.contains("A summary wasn\u{2019}t produced") {
            return Ok(Fetched {
                notes: None,
                transcript: None,
                signals: Vec::new(),
                participants: Vec::new(),
                content_hash: content_hash(None, None),
            });
        }

        let (participants, owner_listed) = self.attendee_lines(&split.notes);
        let notes = (!split.notes.trim().is_empty()).then(|| split.notes.clone());
        let content_hash = content_hash(notes.as_deref(), split.transcript.as_deref());
        Ok(Fetched {
            notes,
            transcript: split.transcript.map(|text| Transcript {
                source: SourceName::Gemini,
                text: Some(text),
                expected_chars: None,
                link: Some(doc_link(&c.id)),
            }),
            signals: if owner_listed { vec![Signal::GeminiAttendee] } else { Vec::new() },
            participants,
            content_hash,
        })
    }
}

fn content_hash(notes: Option<&str>, transcript: Option<&str>) -> String {
    let mut h = Sha256::new();
    h.update(notes.unwrap_or("").as_bytes());
    h.update([0u8]);
    h.update(transcript.unwrap_or("").as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Tab titles in order, depth first (parents before their children).
pub fn tab_titles(doc: &Value) -> Vec<String> {
    fn walk(tabs: &Value, out: &mut Vec<String>) {
        for t in tabs.as_array().into_iter().flatten() {
            out.push(t["tabProperties"]["title"].as_str().unwrap_or("").to_string());
            walk(&t["childTabs"], out);
        }
    }
    let mut out = Vec::new();
    walk(&doc["tabs"], &mut out);
    out
}

#[derive(Debug, PartialEq, Eq)]
pub struct Split {
    pub notes: String,
    pub transcript: Option<String>,
}

/// Lines of `s` with their byte offsets (the line text excludes `\n`).
fn lines_with_offsets(s: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut pos = 0;
    s.split_inclusive('\n').map(move |l| {
        let start = pos;
        pos += l.len();
        (start, l.trim_end_matches(['\n', '\r']))
    })
}

fn heading_text(line: &str) -> Option<String> {
    let rest = line.trim_start_matches('#');
    let hashes = line.len() - rest.len();
    if !(1..=6).contains(&hashes) || !rest.starts_with([' ', '\t']) {
        return None;
    }
    // Exports append an anchor to some headings: `### **00:00:01** {#00:00:01}`.
    let rest = Regex::new(r"\s*\{#[^}]*\}\s*$").unwrap().replace(rest, "").into_owned();
    Some(rest.replace(['*', '\\', '_'], "").trim().to_string())
}

fn is_transcript_heading(line: &str) -> bool {
    let Some(t) = heading_text(line) else { return false };
    let lower = t.to_ascii_lowercase();
    match lower.strip_suffix("transcript") {
        Some("") => true,
        Some(before) => !before.ends_with(|c: char| c.is_alphanumeric()),
        None => false,
    }
}

fn is_timestamp_heading(line: &str) -> bool {
    heading_text(line).is_some_and(|t| Regex::new(r"^\d{1,2}:\d{2}(:\d{2})?$").unwrap().is_match(&t))
}

/// Byte offset of the start of the transcript heading line, if there is one.
fn transcript_start(export: &str) -> Option<usize> {
    let lines: Vec<(usize, &str)> = lines_with_offsets(export).collect();
    let candidates: Vec<usize> = (0..lines.len()).filter(|&i| is_transcript_heading(lines[i].1)).collect();
    let followed_by_timestamp = |i: usize| {
        lines[i + 1..].iter().map(|(_, l)| *l).find(|l| !l.trim().is_empty()).is_some_and(is_timestamp_heading)
    };
    candidates.iter().copied().find(|&i| followed_by_timestamp(i)).or_else(|| candidates.last().copied()).map(|i| lines[i].0)
}

/// Splits an export into notes and transcript; see the module docs for the exact rule.
/// `None` means a Transcript tab exists but its heading was not found in the export.
pub fn split_export(export: &str, has_transcript_tab: bool) -> Option<Split> {
    match transcript_start(export) {
        Some(h) => Some(Split {
            notes: export[..h].trim_end_matches(['\n', '\r']).to_string(),
            transcript: Some(export[h..].to_string()),
        }),
        None if has_transcript_tab => None,
        None => Some(Split { notes: export.to_string(), transcript: None }),
    }
}

/// Counts and shape descriptions only, for `vaire spike gemini`. Never any text from the doc.
pub fn boundary_report(export: &str, tab_titles: &[String]) -> String {
    let lines: Vec<(usize, &str)> = lines_with_offsets(export).collect();
    let mut parts = vec![format!("export {} chars", export.chars().count()), format!("{} tabs", tab_titles.len())];
    let norm = |s: &str| s.replace(['*', '\\', '_'], "").trim_start_matches('#').trim().to_ascii_lowercase();
    let title_lines = tab_titles
        .iter()
        .filter(|t| !t.is_empty())
        .filter(|t| lines.iter().any(|(_, l)| norm(l) == t.to_ascii_lowercase()))
        .count();
    parts.push(format!("tab titles present as their own line in export: {title_lines} of {}", tab_titles.len()));
    match transcript_start(export) {
        Some(h) => {
            let idx = lines.iter().position(|(o, _)| *o == h).unwrap();
            let line = lines[idx].1;
            let hashes = line.len() - line.trim_start_matches('#').len();
            let blanks_before = lines[..idx].iter().rev().take_while(|(_, l)| l.is_empty()).count();
            let next_ts = lines[idx + 1..].iter().map(|(_, l)| *l).find(|l| !l.trim().is_empty()).is_some_and(is_timestamp_heading);
            let bold = line.contains("**");
            let esc = line.contains("\\-");
            parts.push(format!(
                "transcript boundary form: {}-hash heading{}{} ending in 'Transcript', {} blank line(s) before, next non-blank line is a timestamp heading: {}",
                hashes,
                if bold { ", bold" } else { "" },
                if esc { ", escaped hyphen" } else { "" },
                blanks_before,
                next_ts
            ));
            parts.push(format!("notes {} chars, transcript {} chars", export[..h].trim_end_matches(['\n', '\r']).chars().count(), export[h..].chars().count()));
        }
        None => parts.push("no transcript heading in export".to_string()),
    }
    parts.join("; ")
}

impl GeminiSource {
    /// Attendee and participant lines of the notes. `Invited` lines are ignored on purpose:
    /// being invited is not attending. Returns the people named and whether the owner is among them.
    fn attendee_lines(&self, notes: &str) -> (Vec<Attendee>, bool) {
        let label = Regex::new(r"(?i)^(?:attendees|participants)\s*:\s*(.*)$").unwrap();
        let link = Regex::new(r"\[([^\]]*)\]\(mailto:([^)\s]+)\)").unwrap();
        let email = Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").unwrap();
        let mut people: Vec<Attendee> = Vec::new();
        let name = self.owner_name.trim().to_lowercase();
        for line in notes.lines() {
            let plain = line.replace('*', "");
            let plain = plain.trim_start_matches(|c: char| c.is_whitespace() || "#>-•".contains(c));
            let Some(c) = label.captures(plain) else { continue };
            let body = c[1].to_string();
            let mut rest = body.clone();
            for l in link.captures_iter(&body) {
                let n = l[1].trim();
                people.push(Attendee { name: (!n.is_empty() && n != &l[2]).then(|| n.to_string()), email: Some(l[2].to_string()), response: None });
            }
            rest = link.replace_all(&rest, "").into_owned();
            for part in rest.split([',', ';']) {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                match email.find(part) {
                    Some(m) => {
                        let n = part.replace(m.as_str(), "").replace(['<', '>', '(', ')'], "");
                        let n = n.trim();
                        people.push(Attendee { name: (!n.is_empty()).then(|| n.to_string()), email: Some(m.as_str().to_string()), response: None });
                    }
                    None => people.push(Attendee { name: Some(part.to_string()), email: None, response: None }),
                }
            }
        }
        // Exact, case-insensitive: a whole email or a whole name, never a substring of the line.
        let owner = people.iter().any(|p| {
            p.email.as_deref().is_some_and(|e| self.owner_emails.iter().any(|o| !o.is_empty() && o.eq_ignore_ascii_case(e)))
                || p.name.as_deref().is_some_and(|n| !name.is_empty() && n.trim().to_lowercase() == name)
        });
        (people, owner)
    }
}
