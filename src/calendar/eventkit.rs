//! EventKit calendar access (macOS) and the pure key function that maps an
//! EventKit event onto the Google Calendar instance ID used as the meeting key.

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;

use crate::model::Attendee;
#[cfg(target_os = "macos")]
use super::{CalendarEvent, CalendarProvider};
#[cfg(target_os = "macos")]
use crate::sources::SourceError;

/// Lowercase, unpadded RFC 4648 base32hex (the alphabet Google uses for event IDs).
fn base32hex_lower(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let mut out = String::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
        acc &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Strips a trailing `_R<YYYYMMDD>[T<HHMMSS>]` (split-series marker) from a Google base.
fn strip_split_marker(base: &str) -> &str {
    let Some(i) = base.rfind("_R") else { return base };
    let tail = &base[i + 2..];
    let (date, time) = match tail.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (tail, None),
    };
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    if digits(date, 8) && time.is_none_or(|t| digits(t, 6)) {
        &base[..i]
    } else {
        base
    }
}

/// The meeting key for an EventKit event, equal to the Google Calendar event instance ID.
///
/// EventKit's external identifier is the iCalUID: `<id>@google.com`,
/// `<id>_R<date>[T<time>]@google.com` (split series), either with `/RID=<seconds since
/// 2001-01-01Z>` for detached occurrences, or a non-Google UID. Google bases lose the
/// `@google.com` and split marker; other UIDs become `_` + lowercase base32hex of their bytes.
/// Recurring instances (`is_recurring` or a `/RID=`) get `_YYYYMMDDTHHMMSSZ` (UTC) for the
/// original occurrence, or `_YYYYMMDD` (local date in `tz`) for all-day events. The original
/// occurrence is the `/RID=` time when present, else `occurrence`. Without an external ID the
/// key is `ek-<item_id>`.
pub fn canonical_key(
    external_id: Option<&str>,
    item_id: &str,
    is_recurring: bool,
    occurrence: DateTime<Utc>,
    all_day: bool,
    tz: Tz,
) -> String {
    let Some(external) = external_id.filter(|e| !e.is_empty()) else {
        return format!("ek-{item_id}");
    };
    let (uid, rid) = match external.rsplit_once("/RID=") {
        Some((uid, n)) => (uid, n.parse::<i64>().ok()),
        None => (external, None),
    };
    let base = match uid.strip_suffix("@google.com") {
        Some(id) => strip_split_marker(id).to_string(),
        None => format!("_{}", base32hex_lower(uid.as_bytes())),
    };
    let original = rid
        .and_then(|secs| DateTime::from_timestamp(secs + COCOA_EPOCH_UNIX, 0))
        .unwrap_or(occurrence);
    if !(is_recurring || rid.is_some()) {
        return base;
    }
    if all_day {
        format!("{base}_{}", original.with_timezone(&tz).format("%Y%m%d"))
    } else {
        format!("{base}_{}", original.format("%Y%m%dT%H%M%SZ"))
    }
}

/// The Google-compatible response string for a raw `EKParticipantStatus` code
/// (Unknown 0, Pending 1, Accepted 2, Declined 3, Tentative 4, Delegated 5, Completed 6,
/// InProcess 7). Everything that is not a clear answer is `needsAction`.
pub fn participant_status_strings(code: isize) -> &'static str {
    match code {
        2 => "accepted",
        3 => "declined",
        4 => "tentative",
        _ => "needsAction",
    }
}

/// The address in a `mailto:` URL (scheme matched case-insensitively, percent-decoded, any
/// `?query` dropped). Any other URL, or an empty address, is `None`.
pub fn mailto_email(url: &str) -> Option<String> {
    let scheme = url.get(..7)?;
    if !scheme.eq_ignore_ascii_case("mailto:") {
        return None;
    }
    let addr = url[7..].split('?').next().unwrap_or("");
    let bytes = addr.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let email = String::from_utf8_lossy(&out).trim().to_string();
    (!email.is_empty()).then_some(email)
}

fn non_empty(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// An event organizer. Organizers carry no response. `None` when neither a name nor an email is known.
pub fn organizer_mapped(name: Option<&str>, url: Option<&str>) -> Option<Attendee> {
    let name = non_empty(name);
    let email = url.and_then(mailto_email);
    (name.is_some() || email.is_some()).then_some(Attendee { name, email, response: None })
}

/// An event attendee with its response string.
pub fn attendee_mapped(name: Option<&str>, url: Option<&str>, status_code: isize) -> Attendee {
    Attendee {
        name: non_empty(name),
        email: url.and_then(mailto_email),
        response: Some(participant_status_strings(status_code).to_string()),
    }
}

/// True for `EKEventStatus::Canceled` (raw 3); such events are dropped, as Google's `cancelled` are.
pub fn is_cancelled_status(code: isize) -> bool {
    code == 3
}

/// An event's own `URL` field as a meeting link: only `https` URLs qualify.
pub fn event_url_link(url: &str) -> Option<String> {
    let https = url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"));
    (https && url.len() > 8).then(|| url.to_string())
}

const LINK_DOMAINS: [&str; 3] = ["meet.google.com", "zoom.us", "teams.microsoft.com"];
const LINK_TRAILING: &[char] = &['.', ',', ';', ')', '>', ']'];

/// The first `https://` URL in `notes` whose host is, or is a subdomain of, a known meeting
/// domain. Each whitespace-separated token is judged by its first `https://` only, so a
/// meeting URL tucked into another site's query string does not count.
pub fn meeting_link_from_notes(notes: &str) -> Option<String> {
    for token in notes.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<')) {
        let Some(at) = token.to_ascii_lowercase().find("https://") else { continue };
        let url = token[at..].trim_end_matches(LINK_TRAILING);
        let rest = &url[8..];
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = authority.rsplit('@').next().unwrap_or("");
        let host = host_port.split(':').next().unwrap_or("").to_ascii_lowercase();
        if authority.contains('@') {
            continue; // userinfo tricks: https://meet.google.com@evil.com/
        }
        if LINK_DOMAINS.iter().any(|d| host == *d || host.ends_with(&format!(".{d}"))) {
            return Some(url.to_string());
        }
    }
    None
}

/// Start and end of an all-day event: local midnight on `first_day` in `tz`, to local midnight
/// after `last_day` (the last day the event covers, inclusive). A missing local midnight (DST
/// gap) becomes the first valid instant after it. An inverted range is one day long.
pub fn all_day_range(
    first_day: NaiveDate,
    last_day: NaiveDate,
    tz: Tz,
) -> Option<(chrono::DateTime<chrono::FixedOffset>, chrono::DateTime<chrono::FixedOffset>)> {
    let last = last_day.max(first_day);
    let start = super::google::midnight_in(first_day, tz)?;
    let end = super::google::midnight_in(last.succ_opt()?, tz)?;
    Some((start, end))
}

/// 2001-01-01T00:00:00Z (Cocoa reference date) as Unix seconds.
const COCOA_EPOCH_UNIX: i64 = 978_307_200;

/// One row of the spike output. No event titles: only the title's length.
#[cfg(target_os = "macos")]
#[derive(Debug, serde::Serialize)]
pub struct SpikeRow {
    pub key: String,
    pub title_len: usize,
    pub start: String,
    pub all_day: bool,
    pub calendar_title: String,
}

#[cfg(target_os = "macos")]
fn to_utc(d: &objc2_foundation::NSDate) -> DateTime<Utc> {
    let secs = d.timeIntervalSince1970();
    DateTime::from_timestamp_millis((secs * 1000.0).round() as i64).unwrap_or_default()
}

/// Request full calendar access and wait for the answer (the prompt may be showing).
#[cfg(target_os = "macos")]
fn request_access(store: &objc2_event_kit::EKEventStore) -> anyhow::Result<()> {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::NSError;

    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let block = RcBlock::new(move |granted: Bool, err: *mut NSError| {
        let outcome = if granted.as_bool() {
            Ok(())
        } else if err.is_null() {
            Err("calendar access was not granted".to_string())
        } else {
            // SAFETY: EventKit passes a valid NSError when non-null.
            Err(unsafe { &*err }.localizedDescription().to_string())
        };
        let _ = tx.send(outcome);
    });
    // SAFETY: the block pointer is valid for the call; RcBlock keeps it alive until we return.
    unsafe { store.requestFullAccessToEventsWithCompletion(RcBlock::as_ptr(&block)) };
    match rx.recv_timeout(std::time::Duration::from_secs(300)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => anyhow::bail!("calendar access denied: {e}"),
        Err(_) => anyhow::bail!("timed out waiting for the calendar permission answer"),
    }
}

/// `vaire auth calendar`: asks for full calendar access with a fresh event store. Returns whether it
/// was granted. Touches neither the keychain nor the config.
#[cfg(target_os = "macos")]
pub fn request_access_blocking() -> anyhow::Result<bool> {
    // SAFETY: plain Objective-C allocation and init of an object we own.
    let store = unsafe { objc2_event_kit::EKEventStore::new() };
    match request_access(&store) {
        Ok(()) => Ok(true),
        Err(e) if e.to_string().starts_with("calendar access denied") => Ok(false),
        Err(e) => Err(e),
    }
}

/// Why the store could not be queried. Content-free by construction.
#[cfg(target_os = "macos")]
#[derive(Debug)]
struct PermissionDenied;

/// An event store with full calendar access, asking for it when the user has not been asked yet.
/// Denied, restricted or write-only access, and a refusal after asking, are `PermissionDenied`.
#[cfg(target_os = "macos")]
fn open_store() -> Result<objc2::rc::Retained<objc2_event_kit::EKEventStore>, PermissionDenied> {
    use objc2_event_kit::{EKAuthorizationStatus, EKEntityType, EKEventStore};

    // SAFETY: plain Objective-C calls on objects we own; no pointers escape.
    let status = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) };
    if status == EKAuthorizationStatus::Denied
        || status == EKAuthorizationStatus::Restricted
        || status == EKAuthorizationStatus::WriteOnly
    {
        return Err(PermissionDenied);
    }
    let store = unsafe { EKEventStore::new() };
    if status != EKAuthorizationStatus::FullAccess {
        request_access(&store).map_err(|_| PermissionDenied)?;
    }
    Ok(store)
}

/// Runs `f` on the non-cancelled events whose start date is in `[from, to)` (EventKit also
/// returns events that merely overlap the range). The store stays alive for the whole of `f`,
/// since events must not outlive their store, and everything runs in one autorelease pool.
#[cfg(target_os = "macos")]
fn with_events<R>(
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    f: impl FnOnce(&[objc2::rc::Retained<objc2_event_kit::EKEvent>]) -> R,
) -> Result<R, PermissionDenied> {
    use objc2_foundation::NSDate;

    objc2::rc::autoreleasepool(|_| {
        let store = open_store()?;
        let start = NSDate::dateWithTimeIntervalSince1970(from.timestamp() as f64);
        let end = NSDate::dateWithTimeIntervalSince1970(to.timestamp() as f64);
        // SAFETY: plain Objective-C calls; `store` outlives the query and `f`.
        let events = unsafe {
            let predicate = store.predicateForEventsWithStartDate_endDate_calendars(&start, &end, None);
            store.eventsMatchingPredicate(&predicate)
        };
        let kept: Vec<_> = events
            .iter()
            .filter(|ev| unsafe {
                let starts = to_utc(&ev.startDate());
                starts >= from && starts < to && !is_cancelled_status(ev.status().0)
            })
            .collect();
        let out = f(&kept);
        drop(kept);
        drop(events);
        drop(store);
        Ok(out)
    })
}

/// The meeting key of an EventKit event (see `canonical_key`).
#[cfg(target_os = "macos")]
fn event_key(ev: &objc2_event_kit::EKEvent, tz: Tz) -> String {
    // SAFETY: read-only property getters.
    unsafe {
        let occurrence = ev.occurrenceDate().unwrap_or_else(|| ev.startDate());
        let external = ev.calendarItemExternalIdentifier().map(|s| s.to_string());
        canonical_key(
            external.as_deref(),
            &ev.calendarItemIdentifier().to_string(),
            ev.isDetached() || ev.hasRecurrenceRules(),
            to_utc(&occurrence),
            ev.isAllDay(),
            tz,
        )
    }
}

/// Events whose start date is in `[from, to)`, as spike rows (no titles).
#[cfg(target_os = "macos")]
pub fn spike_rows(from: DateTime<Utc>, to: DateTime<Utc>, tz: Tz) -> anyhow::Result<Vec<SpikeRow>> {
    let mut rows: Vec<SpikeRow> = with_events(from, to, |events| {
        events
            .iter()
            .map(|ev| unsafe {
                SpikeRow {
                    key: event_key(ev, tz),
                    title_len: ev.title().to_string().chars().count(),
                    start: to_utc(&ev.startDate()).to_rfc3339(),
                    all_day: ev.isAllDay(),
                    calendar_title: ev.calendar().map(|c| c.title().to_string()).unwrap_or_default(),
                }
            })
            .collect()
    })
    .map_err(|_| anyhow::anyhow!("calendar permission"))?;
    rows.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.key.cmp(&b.key)));
    Ok(rows)
}

/// Calendar provider backed by the macOS Calendar database (EventKit).
///
/// Optional alternative to the default Google provider. Known gap: Google's CalDAV account
/// hides some declined meetings from EventKit, so a declined meeting that has notes may be
/// missing here. That is why Google is the default.
#[cfg(target_os = "macos")]
pub struct EventKitCalendar {
    tz: Tz,
}

#[cfg(target_os = "macos")]
impl EventKitCalendar {
    pub fn new(tz: Tz) -> Self {
        Self { tz }
    }
}

#[cfg(target_os = "macos")]
fn to_fixed(d: DateTime<Utc>, tz: Tz) -> chrono::DateTime<chrono::FixedOffset> {
    d.with_timezone(&tz).fixed_offset()
}

/// Map one EKEvent. All-day events are whole days in `tz`, taken from the event's own local dates.
#[cfg(target_os = "macos")]
fn map_event(ev: &objc2_event_kit::EKEvent, tz: Tz) -> CalendarEvent {
    // SAFETY: read-only property getters on a live event.
    unsafe {
        let all_day = ev.isAllDay();
        let starts = to_utc(&ev.startDate());
        let ends = to_utc(&ev.endDate()).max(starts);
        let (start, end) = if all_day {
            // All-day dates are midnight in the event's zone, or the system zone when floating.
            let zone: Option<Tz> = ev.timeZone().and_then(|z| z.name().to_string().parse().ok());
            let day = |d: DateTime<Utc>| match zone {
                Some(z) => d.with_timezone(&z).date_naive(),
                None => d.with_timezone(&chrono::Local).date_naive(),
            };
            // EventKit ends all-day events at 23:59:59; one second back is the last covered day.
            let last = day((ends - chrono::Duration::seconds(1)).max(starts));
            all_day_range(day(starts), last, tz).unwrap_or((to_fixed(starts, tz), to_fixed(ends, tz)))
        } else {
            (to_fixed(starts, tz), to_fixed(ends, tz))
        };
        let mut attendees = Vec::new();
        let mut self_response = None;
        for p in ev.attendees().iter().flat_map(|a| a.iter()) {
            let status = p.participantStatus().0;
            if p.isCurrentUser() {
                self_response = Some(participant_status_strings(status).to_string());
            }
            attendees.push(attendee_mapped(
                p.name().map(|n| n.to_string()).as_deref(),
                p.URL().absoluteString().map(|u| u.to_string()).as_deref(),
                status,
            ));
        }
        let organizer = ev.organizer().and_then(|o| {
            organizer_mapped(
                o.name().map(|n| n.to_string()).as_deref(),
                o.URL().absoluteString().map(|u| u.to_string()).as_deref(),
            )
        });
        let meeting_link = ev
            .URL()
            .and_then(|u| u.absoluteString())
            .and_then(|u| event_url_link(&u.to_string()))
            .or_else(|| ev.notes().and_then(|n| meeting_link_from_notes(&n.to_string())));
        let title = ev.title().to_string();
        CalendarEvent {
            key: event_key(ev, tz),
            title: if title.trim().is_empty() { "(no title)".to_string() } else { title },
            start,
            end,
            all_day,
            organizer,
            attendees,
            self_response,
            meeting_link,
            gemini_doc_ids: Vec::new(),
        }
    }
}

/// The blocking half of `EventKitCalendar::events`; also used by the spike.
#[cfg(target_os = "macos")]
pub fn events_blocking(from: DateTime<Utc>, to: DateTime<Utc>, tz: Tz) -> Result<Vec<CalendarEvent>, SourceError> {
    let mut out: Vec<CalendarEvent> = with_events(from, to, |events| events.iter().map(|ev| map_event(ev, tz)).collect())
        .map_err(|_| SourceError::Unavailable("calendar permission".into()))?;
    out.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.key.cmp(&b.key)));
    Ok(out)
}

#[cfg(target_os = "macos")]
#[async_trait::async_trait]
impl CalendarProvider for EventKitCalendar {
    async fn events(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<CalendarEvent>, SourceError> {
        let tz = self.tz;
        // EventKit is synchronous (and may wait on a permission prompt): keep it off the runtime.
        tokio::task::spawn_blocking(move || events_blocking(from, to, tz))
        .await
        .map_err(|_| SourceError::Failed("calendar eventkit task".into()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    const CHI: Tz = Tz::America__Chicago;

    #[test]
    fn canonical_key_google_single() {
        let k = canonical_key(Some("abc123@google.com"), "i", false, at("2026-12-02T19:00:00Z"), false, CHI);
        assert_eq!(k, "abc123");
    }

    #[test]
    fn canonical_key_google_recurring_timed() {
        let k = canonical_key(Some("abc123@google.com"), "i", true, at("2026-12-02T19:00:00Z"), false, CHI);
        assert_eq!(k, "abc123_20261202T190000Z");
    }

    #[test]
    fn canonical_key_split_series_strips_marker() {
        let k = canonical_key(Some("abc123_R20260904T162000@google.com"), "i", true, at("2026-11-20T17:20:00Z"), false, CHI);
        assert_eq!(k, "abc123_20261120T172000Z");
        let k = canonical_key(Some("abc123_R20260904@google.com"), "i", false, at("2026-11-20T17:20:00Z"), false, CHI);
        assert_eq!(k, "abc123");
    }

    #[test]
    fn canonical_key_rid_detached_uses_rid_time() {
        // 816888000 s after 2001-01-01Z is 2026-11-20T17:20:00Z; occurrence (moved) differs.
        let k = canonical_key(Some("abc@google.com/RID=816888000"), "i", false, at("2026-11-21T01:00:00Z"), false, CHI);
        assert_eq!(k, "abc_20261120T172000Z");
    }

    #[test]
    fn canonical_key_recurring_all_day_appends_local_date() {
        let occ = Tz::Pacific__Auckland.with_ymd_and_hms(2026, 12, 2, 0, 0, 0).unwrap().with_timezone(&Utc);
        assert_eq!(occ.format("%Y%m%d").to_string(), "20261201");
        let k = canonical_key(Some("abc123@google.com"), "i", true, occ, true, Tz::Pacific__Auckland);
        assert_eq!(k, "abc123_20261202");
    }

    #[test]
    fn canonical_key_single_all_day_has_no_suffix() {
        let k = canonical_key(Some("abc123@google.com"), "i", false, at("2026-12-02T06:00:00Z"), true, CHI);
        assert_eq!(k, "abc123");
    }

    #[test]
    fn canonical_key_non_google_single_is_base32hex() {
        let k = canonical_key(Some("DEADBEEF-0000-4000-8000-00000000F00D"), "i", false, at("2026-12-02T19:00:00Z"), false, CHI);
        assert_eq!(k, "_8h2k2h228l2kcb9g60o30b9k60o30b9o60o30b9g60o30c1g60o4cc1g8g");
    }

    #[test]
    fn canonical_key_non_google_recurring_appends_suffix() {
        let k = canonical_key(Some("DEADBEEF-0000-4000-8000-00000000F00D"), "i", true, at("2026-12-02T19:00:00Z"), false, CHI);
        assert_eq!(k, "_8h2k2h228l2kcb9g60o30b9k60o30b9o60o30b9g60o30c1g60o4cc1g8g_20261202T190000Z");
        let k = canonical_key(Some("DEADBEEF-0000-4000-8000-00000000F00D/RID=816888000"), "i", false, at("2026-12-09T19:00:00Z"), false, CHI);
        assert_eq!(k, "_8h2k2h228l2kcb9g60o30b9k60o30b9o60o30b9g60o30c1g60o4cc1g8g_20261120T172000Z");
    }

    #[test]
    fn canonical_key_no_external_id_falls_back_to_item_id() {
        let k = canonical_key(None, "ITEM-9", false, at("2026-12-02T19:00:00Z"), false, CHI);
        assert_eq!(k, "ek-ITEM-9");
        let k = canonical_key(Some(""), "ITEM-9", true, at("2026-12-02T19:00:00Z"), false, CHI);
        assert_eq!(k, "ek-ITEM-9");
    }

    #[test]
    fn participant_status_strings_maps_every_code() {
        // Unknown 0, Pending 1, Accepted 2, Declined 3, Tentative 4, Delegated 5, Completed 6, InProcess 7.
        let got: Vec<&str> = (0..=7).map(participant_status_strings).collect();
        assert_eq!(
            got,
            ["needsAction", "needsAction", "accepted", "declined", "tentative", "needsAction", "needsAction", "needsAction"]
        );
        assert_eq!(participant_status_strings(99), "needsAction");
    }

    #[test]
    fn mailto_email_parses_and_decodes() {
        assert_eq!(mailto_email("mailto:a@b.com").as_deref(), Some("a@b.com"));
        assert_eq!(mailto_email("MAILTO:a@b.com").as_deref(), Some("a@b.com"));
        assert_eq!(mailto_email("mailto:a%2Bx%40b.com").as_deref(), Some("a+x@b.com"));
        assert_eq!(mailto_email("mailto:a@b.com?subject=hi").as_deref(), Some("a@b.com"));
        assert_eq!(mailto_email("mailto:"), None);
        assert_eq!(mailto_email("https://example.com/p/123"), None);
        assert_eq!(mailto_email("/principals/users/1"), None);
    }

    #[test]
    fn organizer_mapped_has_no_response() {
        let o = organizer_mapped(Some("Ada"), Some("mailto:ada@x.com")).unwrap();
        assert_eq!(o, Attendee { name: Some("Ada".into()), email: Some("ada@x.com".into()), response: None });
        // A non-mailto URL leaves the email empty but keeps the name.
        let o = organizer_mapped(Some("Ada"), Some("https://x/p/1")).unwrap();
        assert_eq!((o.name.as_deref(), o.email), (Some("Ada"), None));
        assert_eq!(organizer_mapped(Some(""), Some("https://x/p/1")), None);
        assert_eq!(organizer_mapped(None, None), None);
    }

    #[test]
    fn attendee_mapped_carries_status() {
        let a = attendee_mapped(Some("Bo"), Some("mailto:bo@x.com"), 3);
        assert_eq!(a, Attendee { name: Some("Bo".into()), email: Some("bo@x.com".into()), response: Some("declined".into()) });
    }

    #[test]
    fn meeting_link_from_notes_finds_known_hosts() {
        let n = "Agenda\nJoin: https://meet.google.com/abc-defg-hij.\nthanks";
        assert_eq!(meeting_link_from_notes(n).as_deref(), Some("https://meet.google.com/abc-defg-hij"));
        let n = "zoom (https://us02web.zoom.us/j/123?pwd=x) ok";
        assert_eq!(meeting_link_from_notes(n).as_deref(), Some("https://us02web.zoom.us/j/123?pwd=x"));
        let n = "<https://teams.microsoft.com/l/meetup-join/x>,";
        assert_eq!(meeting_link_from_notes(n).as_deref(), Some("https://teams.microsoft.com/l/meetup-join/x"));
        assert_eq!(meeting_link_from_notes("https://zoom.us/j/1").as_deref(), Some("https://zoom.us/j/1"));
    }

    #[test]
    fn meeting_link_from_notes_picks_first_matching() {
        let n = "see https://example.com/a then https://zoom.us/j/9 and https://meet.google.com/x";
        assert_eq!(meeting_link_from_notes(n).as_deref(), Some("https://zoom.us/j/9"));
    }

    #[test]
    fn meeting_link_from_notes_rejects_lookalikes_and_http() {
        assert_eq!(meeting_link_from_notes("https://notzoom.us.evil.com/j/1"), None);
        assert_eq!(meeting_link_from_notes("https://evilzoom.us/j/1"), None);
        assert_eq!(meeting_link_from_notes("https://meet.google.com@evil.com/x"), None);
        assert_eq!(meeting_link_from_notes("https://evil.com/?u=https://zoom.us/j/1x"), None);
        assert_eq!(meeting_link_from_notes("http://zoom.us/j/1"), None);
        assert_eq!(meeting_link_from_notes("no links here"), None);
    }

    #[test]
    fn all_day_range_spans_whole_days_in_config_tz() {
        let d = |y, m, dd| chrono::NaiveDate::from_ymd_opt(y, m, dd).unwrap();
        let (s, e) = all_day_range(d(2026, 12, 2), d(2026, 12, 3), CHI).unwrap();
        assert_eq!(s.to_rfc3339(), "2026-12-02T00:00:00-06:00");
        assert_eq!(e.to_rfc3339(), "2026-12-04T00:00:00-06:00");
        // A single day ends at the next midnight; an inverted range collapses to one day.
        let (s, e) = all_day_range(d(2026, 12, 2), d(2026, 12, 2), CHI).unwrap();
        assert_eq!((s.to_rfc3339(), e.to_rfc3339()), ("2026-12-02T00:00:00-06:00".into(), "2026-12-03T00:00:00-06:00".into()));
        let (_, e) = all_day_range(d(2026, 12, 2), d(2026, 12, 1), CHI).unwrap();
        assert_eq!(e.to_rfc3339(), "2026-12-03T00:00:00-06:00");
    }

    #[test]
    fn all_day_range_handles_dst_gap_midnight() {
        // Santiago springs forward at local midnight on 2026-09-06: 00:00 does not exist.
        let d = chrono::NaiveDate::from_ymd_opt(2026, 9, 6).unwrap();
        let (s, _) = all_day_range(d, d, Tz::America__Santiago).unwrap();
        assert_eq!(s.format("%H:%M").to_string(), "01:00");
    }

    #[test]
    fn is_cancelled_status_only_for_canceled() {
        // EKEventStatus: None 0, Confirmed 1, Tentative 2, Canceled 3.
        let got: Vec<bool> = (0..=3).map(is_cancelled_status).collect();
        assert_eq!(got, [false, false, false, true]);
    }

    #[test]
    fn event_url_link_requires_https() {
        assert_eq!(event_url_link("https://zoom.us/j/1").as_deref(), Some("https://zoom.us/j/1"));
        assert_eq!(event_url_link("HTTPS://example.com/x").as_deref(), Some("HTTPS://example.com/x"));
        assert_eq!(event_url_link("http://example.com/x"), None);
        assert_eq!(event_url_link("tel:+15551234"), None);
        assert_eq!(event_url_link("webcal://x/y"), None);
        assert_eq!(event_url_link(""), None);
    }
}
