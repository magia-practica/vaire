//! Google Calendar provider: `events.list` on the primary calendar.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::Value;

use super::{CalendarEvent, CalendarProvider};
use crate::auth::google::{AccessToken, Endpoints};
use crate::googleapi::GoogleHttp;
use crate::model::Attendee;
use crate::sources::SourceError;

const PAGE: u32 = 250;
const MAX_PAGES: usize = 200;
const KIND: &str = "calendar events.list";

pub struct GoogleCalendar {
    http: GoogleHttp,
    base: String,
    tz: Tz,
}

impl GoogleCalendar {
    pub fn new(auth: Arc<dyn AccessToken>, tz: Tz) -> Self {
        Self::with_endpoints(auth, tz, &Endpoints::default())
    }

    pub fn with_endpoints(auth: Arc<dyn AccessToken>, tz: Tz, ep: &Endpoints) -> Self {
        Self { http: GoogleHttp::new(auth), base: ep.calendar.clone(), tz }
    }
}

/// The doc ID in `https://docs.google.com/document/d/<id>/edit`.
pub fn doc_id_from_url(url: &str) -> Option<String> {
    let rest = &url[url.find("/d/")? + 3..];
    let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (!id.is_empty()).then_some(id)
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

fn person(v: &Value, with_response: bool) -> Attendee {
    Attendee {
        name: text(&v["displayName"]),
        email: text(&v["email"]),
        response: if with_response { text(&v["responseStatus"]) } else { None },
    }
}

/// A calendar time: `dateTime` carries its own offset; `date` is midnight in `tz`.
fn when(v: &Value, tz: Tz) -> Option<(chrono::DateTime<chrono::FixedOffset>, bool)> {
    if let Some(s) = v["dateTime"].as_str() {
        return DateTime::parse_from_rfc3339(s).ok().map(|d| (d, false));
    }
    let d = NaiveDate::parse_from_str(v["date"].as_str()?, "%Y-%m-%d").ok()?;
    Some((midnight_in(d, tz)?, true))
}

/// Local midnight on `d` in `tz`. If it does not exist (a DST gap), the first valid instant after it.
pub(super) fn midnight_in(d: NaiveDate, tz: Tz) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let midnight = d.and_hms_opt(0, 0, 0)?;
    let local = (0..=6)
        .find_map(|i| tz.from_local_datetime(&(midnight + chrono::Duration::minutes(30 * i))).earliest())?;
    Some(local.fixed_offset())
}

fn parse_event(e: &Value, tz: Tz) -> Option<CalendarEvent> {
    if e["status"] == "cancelled" {
        return None;
    }
    let key = text(&e["id"])?;
    let (start, all_day) = when(&e["start"], tz)?;
    let (end, _) = when(&e["end"], tz).unwrap_or((start, all_day));
    let attendees: Vec<&Value> = e["attendees"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    let self_response = attendees.iter().find(|a| a["self"] == true).and_then(|a| text(&a["responseStatus"]));
    let meeting_link = text(&e["hangoutLink"]).or_else(|| {
        e["conferenceData"]["entryPoints"]
            .as_array()?
            .iter()
            .find(|p| p["entryPointType"] == "video")
            .and_then(|p| text(&p["uri"]))
    });
    let mut gemini_doc_ids: Vec<String> = Vec::new();
    for a in e["attachments"].as_array().into_iter().flatten() {
        if !a["title"].as_str().is_some_and(|t| t.contains("Notes by Gemini")) {
            continue;
        }
        if let Some(id) = a["fileUrl"].as_str().and_then(doc_id_from_url) {
            if !gemini_doc_ids.contains(&id) {
                gemini_doc_ids.push(id);
            }
        }
    }
    Some(CalendarEvent {
        key,
        title: text(&e["summary"]).unwrap_or_else(|| "(no title)".to_string()),
        start,
        end,
        all_day,
        organizer: e["organizer"].is_object().then(|| person(&e["organizer"], false)),
        attendees: attendees.iter().map(|a| person(a, true)).collect(),
        self_response,
        meeting_link,
        gemini_doc_ids,
    })
}

#[async_trait]
impl CalendarProvider for GoogleCalendar {
    async fn events(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<CalendarEvent>, SourceError> {
        let url = format!("{}/calendars/primary/events", self.base);
        let rfc = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut q = vec![
                ("timeMin", rfc(from)),
                ("timeMax", rfc(to)),
                ("singleEvents", "true".to_string()),
                ("orderBy", "startTime".to_string()),
                ("maxResults", PAGE.to_string()),
            ];
            if let Some(t) = &token {
                q.push(("pageToken", t.clone()));
            }
            let page = self.http.get_json(KIND, &url, &q).await?;
            out.extend(page["items"].as_array().into_iter().flatten().filter_map(|e| parse_event(e, self.tz)));
            match text(&page["nextPageToken"]) {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
        Err(SourceError::Unavailable("google calendar events.list: too many pages".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_ids() {
        assert_eq!(doc_id_from_url("https://docs.google.com/document/d/abc-_1/edit?usp=x").as_deref(), Some("abc-_1"));
        assert_eq!(doc_id_from_url("https://docs.google.com/document/d/abc").as_deref(), Some("abc"));
        assert_eq!(doc_id_from_url("https://example.com/none"), None);
    }
}
