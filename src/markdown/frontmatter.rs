//! Fixed-schema YAML front matter emitter.
//!
//! The schema and key order are fixed, so this writes the text directly instead of
//! going through a generic serializer. Output must parse back to the same values.

use std::fmt::Write;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: Option<String>,
    pub email: Option<String>,
    pub link: Option<String>,
    pub response: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontMatter {
    pub title: String,
    pub date: NaiveDate,
    pub start: String,
    pub end: String,
    pub duration_minutes: i64,
    pub timezone: String,
    pub organizer: Option<Person>,
    pub attendees: Vec<Person>,
    pub owner_invited: bool,
    pub owner_response: String,
    pub owner_attended: Option<bool>,
    pub attendance_evidence: Vec<String>,
    pub meeting_link: Option<String>,
    pub calendar_event_id: Option<String>,
    pub unscheduled: bool,
    pub sources: Vec<String>,
    pub source_links: Vec<(String, Option<String>)>,
    pub source_status: Vec<(String, Option<String>)>,
    pub has_transcript: bool,
    pub transcript: String,
    pub transcript_source: Option<String>,
    pub tags: Vec<String>,
    pub status: String,
    pub updated: String,
}

static RESOLVES_NON_STRING: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^[-+]?(\.[0-9][0-9_]*|[0-9][0-9_]*(\.[0-9_]*)?)([eE][-+]?[0-9]+)?$",
        r"^[-+]?0[xXoObB][0-9a-fA-F_]+$",
        r"^[-+]?[0-9][0-9_]*(:[0-5]?[0-9])+(\.[0-9_]*)?$",
        r"^[-+]?\.(?i:inf|nan)$",
        r"^[0-9]{4}-[0-9]{1,2}-[0-9]{1,2}([Tt ].*)?$",
    ]
    .iter()
    .map(|p| Regex::new(p).unwrap())
    .collect()
});

const INDICATORS: &str = "-?:,[]{}#&*!|>'\"%@` ";

fn is_control(c: char) -> bool {
    c < ' ' || ('\u{7f}'..='\u{9f}').contains(&c) || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}')
}

fn needs_quotes(s: &str) -> bool {
    if s.is_empty()
        || s.starts_with(|c| INDICATORS.contains(c))
        || s.ends_with(' ')
        || s.ends_with(':')
        || s.contains(": ")
        || s.contains(" #")
        || s == "<<"
        || s == "="
    {
        return true;
    }
    let lower = s.to_lowercase();
    if matches!(lower.as_str(), "y" | "n" | "yes" | "no" | "true" | "false" | "on" | "off" | "null" | "~") {
        return true;
    }
    RESOLVES_NON_STRING.iter().any(|r| r.is_match(s))
}

/// One scalar, plain when that is safe, else single-quoted. Strings holding control
/// characters (newlines included) are double-quoted, because a single-quoted YAML
/// scalar folds line breaks and would not round-trip.
pub fn scalar(s: &str) -> String {
    if s.chars().any(is_control) {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if is_control(c) => {
                    let _ = write!(out, "\\u{:04X}", c as u32);
                }
                c => out.push(c),
            }
        }
        out.push('"');
        out
    } else if needs_quotes(s) {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        s.to_string()
    }
}

fn opt(v: &Option<String>) -> String {
    v.as_deref().map_or_else(|| "null".to_string(), scalar)
}

fn list(out: &mut String, key: &str, items: &[String]) {
    if items.is_empty() {
        let _ = writeln!(out, "{key}: []");
        return;
    }
    let _ = writeln!(out, "{key}:");
    for i in items {
        let _ = writeln!(out, "- {}", scalar(i));
    }
}

fn map(out: &mut String, key: &str, items: &[(String, Option<String>)]) {
    let _ = writeln!(out, "{key}:");
    for (k, v) in items {
        let _ = writeln!(out, "  {k}: {}", opt(v));
    }
}

fn person_fields(out: &mut String, p: &Person, first_prefix: &str, rest_prefix: &str) {
    let _ = writeln!(out, "{first_prefix}name: {}", opt(&p.name));
    let _ = writeln!(out, "{rest_prefix}email: {}", opt(&p.email));
    let _ = writeln!(out, "{rest_prefix}link: {}", opt(&p.link));
    let _ = writeln!(out, "{rest_prefix}response: {}", opt(&p.response));
}

impl FrontMatter {
    /// The `---` delimited block, ending with a newline.
    pub fn emit(&self) -> String {
        let mut o = String::from("---\n");
        let _ = writeln!(o, "title: {}", scalar(&self.title));
        let _ = writeln!(o, "date: {}", self.date.format("%Y-%m-%d"));
        let _ = writeln!(o, "start: {}", scalar(&self.start));
        let _ = writeln!(o, "end: {}", scalar(&self.end));
        let _ = writeln!(o, "duration_minutes: {}", self.duration_minutes);
        let _ = writeln!(o, "timezone: {}", scalar(&self.timezone));
        match &self.organizer {
            None => o.push_str("organizer: null\n"),
            Some(p) => {
                o.push_str("organizer:\n");
                person_fields(&mut o, p, "  ", "  ");
            }
        }
        if self.attendees.is_empty() {
            o.push_str("attendees: []\n");
        } else {
            o.push_str("attendees:\n");
            for p in &self.attendees {
                person_fields(&mut o, p, "- ", "  ");
            }
        }
        let _ = writeln!(o, "owner_invited: {}", self.owner_invited);
        let _ = writeln!(o, "owner_response: {}", scalar(&self.owner_response));
        match self.owner_attended {
            Some(b) => {
                let _ = writeln!(o, "owner_attended: {b}");
            }
            None => o.push_str("owner_attended: null\n"),
        }
        list(&mut o, "attendance_evidence", &self.attendance_evidence);
        let _ = writeln!(o, "meeting_link: {}", opt(&self.meeting_link));
        let _ = writeln!(o, "calendar_event_id: {}", opt(&self.calendar_event_id));
        let _ = writeln!(o, "unscheduled: {}", self.unscheduled);
        list(&mut o, "sources", &self.sources);
        map(&mut o, "source_links", &self.source_links);
        map(&mut o, "source_status", &self.source_status);
        let _ = writeln!(o, "has_transcript: {}", self.has_transcript);
        let _ = writeln!(o, "transcript: {}", scalar(&self.transcript));
        let _ = writeln!(o, "transcript_source: {}", opt(&self.transcript_source));
        list(&mut o, "tags", &self.tags);
        let _ = writeln!(o, "status: {}", scalar(&self.status));
        let _ = writeln!(o, "updated: {}", scalar(&self.updated));
        o.push_str("---\n");
        o
    }
}
