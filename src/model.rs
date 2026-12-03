use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};

/// A notes source. Declaration order is the order used everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceName {
    Granola,
    Yogurt,
    Gemini,
    ClaudeMeetings,
}

impl SourceName {
    pub const ALL: [SourceName; 4] = [
        SourceName::Granola,
        SourceName::Yogurt,
        SourceName::Gemini,
        SourceName::ClaudeMeetings,
    ];

    /// The snake_case name used in markers, tags and front matter.
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceName::Granola => "granola",
            SourceName::Yogurt => "yogurt",
            SourceName::Gemini => "gemini",
            SourceName::ClaudeMeetings => "claude_meetings",
        }
    }

    pub fn parse(s: &str) -> Option<SourceName> {
        SourceName::ALL.into_iter().find(|n| n.as_str() == s)
    }

    pub fn heading(&self) -> &'static str {
        match self {
            SourceName::Granola => "Granola",
            SourceName::Yogurt => "Yogurt",
            SourceName::Gemini => "Gemini",
            SourceName::ClaudeMeetings => "Claude Meetings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    GranolaCapturedByMe,
    SpokeInTranscript,
    ClaudeMeetingsAttended,
    GeminiAttendee,
    SharedNotListed,
}

impl Signal {
    pub fn as_str(&self) -> &'static str {
        match self {
            Signal::GranolaCapturedByMe => "granola_captured_by_me",
            Signal::SpokeInTranscript => "spoke_in_transcript",
            Signal::ClaudeMeetingsAttended => "claude_meetings_attended",
            Signal::GeminiAttendee => "gemini_attendee",
            Signal::SharedNotListed => "shared_not_listed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatus {
    Ok,
    NoNotes,
    Unavailable,
    /// Run report only: the source is enabled but its program is not installed (not degraded).
    NotInstalled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attendee {
    pub name: Option<String>,
    pub email: Option<String>,
    pub response: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionItem {
    pub text: String,
    pub owner_name: Option<String>,
    pub owner_email: Option<String>,
    pub due: Option<NaiveDate>,
    pub sources: Vec<SourceName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub text: String,
    pub sources: Vec<SourceName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deadline {
    pub date: NaiveDate,
    pub text: String,
    pub sources: Vec<SourceName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    pub source: SourceName,
    pub text: Option<String>,
    pub expected_chars: Option<usize>,
    pub link: Option<String>,
}

/// A meeting as staged for rendering (port of `StagedMeeting`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meeting {
    pub key: String,
    pub title: String,
    pub start: DateTime<FixedOffset>,
    pub end: DateTime<FixedOffset>,
    pub organizer: Option<Attendee>,
    pub attendees: Vec<Attendee>,
    /// People known from any source; used to fill attendee names by email.
    pub participants: Vec<Attendee>,
    pub meeting_link: Option<String>,
    pub calendar_event_id: Option<String>,
    pub unscheduled: bool,
    pub owner_invited: bool,
    pub owner_response: Option<String>,
    pub signals: Vec<Signal>,
    pub source_ids: BTreeMap<SourceName, String>,
    pub source_links: BTreeMap<SourceName, Option<String>>,
    pub source_status: BTreeMap<SourceName, SourceStatus>,
    pub notes: BTreeMap<SourceName, String>,
    pub transcript: Option<Transcript>,
    pub action_items: Vec<ActionItem>,
    pub decisions: Vec<Decision>,
    pub deadlines: Vec<Deadline>,
    pub keep_notes: BTreeSet<SourceName>,
    pub keep_transcript: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_order_and_headings() {
        assert_eq!(SourceName::ALL.iter().map(|s| s.heading()).collect::<Vec<_>>(),
            vec!["Granola", "Yogurt", "Gemini", "Claude Meetings"]);
        assert!(SourceName::Granola < SourceName::Yogurt && SourceName::Gemini < SourceName::ClaudeMeetings);
        assert_eq!(serde_json::to_string(&SourceName::ClaudeMeetings).unwrap(), "\"claude_meetings\"");
        assert_eq!(serde_json::to_string(&Signal::SharedNotListed).unwrap(), "\"shared_not_listed\"");
    }
}
