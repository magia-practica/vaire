//! Calendar providers: one event type, one trait.

pub mod eventkit;
pub mod google;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, Utc};

use crate::model::Attendee;
use crate::sources::SourceError;

#[derive(Debug, Clone, PartialEq)]
pub struct CalendarEvent {
    /// The provider's event ID. For a recurring instance this is the instance ID.
    pub key: String,
    pub title: String,
    pub start: DateTime<FixedOffset>,
    pub end: DateTime<FixedOffset>,
    pub all_day: bool,
    pub organizer: Option<Attendee>,
    pub attendees: Vec<Attendee>,
    /// The owner's own `responseStatus`.
    pub self_response: Option<String>,
    pub meeting_link: Option<String>,
    /// Google Doc IDs of "Notes by Gemini" attachments.
    pub gemini_doc_ids: Vec<String>,
}

#[async_trait]
pub trait CalendarProvider: Send + Sync {
    async fn events(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<CalendarEvent>, SourceError>;
}
