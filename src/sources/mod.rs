//! Notes sources: one trait, one adapter per source.

pub mod claude_meetings;
pub mod gemini;
pub mod granola;
pub mod yogurt;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, Utc};

use crate::model::{Attendee, Signal, SourceName, Transcript};

/// A meeting as one source reports it, before matching to a calendar event.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub source: SourceName,
    pub id: String,
    pub other_ids: Vec<String>,
    pub title: String,
    pub start: DateTime<FixedOffset>,
    pub end: Option<DateTime<FixedOffset>>,
    pub attendees: Vec<Attendee>,
    pub calendar_event_id: Option<String>,
    /// Title and start of the calendar event the source linked this meeting to.
    pub calendar_hint: Option<(String, DateTime<FixedOffset>)>,
    /// The source said this meeting has no calendar link (Yogurt's `calendar_event` was null),
    /// as opposed to not knowing (a failed detail read). Such a recording may start late.
    pub calendar_link_absent: bool,
    pub captured_by_me: Option<bool>,
    pub imported: bool,
    pub link: Option<String>,
    pub updated_at: Option<DateTime<FixedOffset>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fetched {
    pub notes: Option<String>,
    pub transcript: Option<Transcript>,
    pub signals: Vec<Signal>,
    pub participants: Vec<Attendee>,
    /// sha256 hex of notes + NUL + transcript text.
    pub content_hash: String,
}

#[derive(Debug, thiserror::Error, PartialEq)]
/// `Unavailable` is for source-wide failures (auth, transport, timeouts, listing); `Failed` is for
/// a problem with one meeting's fetch, which must not degrade the whole source.
pub enum SourceError {
    #[error("source unavailable: {0}")]
    Unavailable(String),
    #[error("fetch failed: {0}")]
    Failed(String),
    #[error("meeting is still in progress")]
    Pending,
}

#[async_trait]
pub trait Source: Send + Sync {
    fn name(&self) -> SourceName;
    async fn list(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Candidate>, SourceError>;
    async fn fetch(&self, c: &Candidate) -> Result<Fetched, SourceError>;

    /// Doc IDs the calendar attached to events; only Gemini uses them. The sync calls this
    /// after listing the calendar and before listing sources.
    fn add_calendar_docs(&self, _ids: &[String]) {}
}
