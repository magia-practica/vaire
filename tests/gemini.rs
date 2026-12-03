//! Gemini adapter, Google Calendar provider and Google token refresh, against a local fake HTTP server.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use vaire::auth::google::{self, Endpoints, GoogleReconnect, StaticToken};
use vaire::calendar::google::GoogleCalendar;
use vaire::calendar::CalendarProvider;
use vaire::model::{Signal, SourceName};
use vaire::sources::gemini::{parse_title, GeminiSource};
use vaire::sources::{Candidate, Source, SourceError};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gemini").join(name)).unwrap()
}

fn fixture_str(name: &str) -> String {
    String::from_utf8(fixture(name)).unwrap()
}

struct Route {
    path: String,
    query: Option<&'static str>,
    status: u16,
    body: Vec<u8>,
}

fn route(path: &str, body: Vec<u8>) -> Route {
    Route { path: path.to_string(), query: None, status: 200, body }
}

struct Fake {
    base: String,
    log: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn endpoints(&self) -> Endpoints {
        Endpoints::local(&self.base)
    }

    fn requests(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

/// A tiny HTTP/1.1 server. First route whose path matches (and whose `query` is contained in
/// the query string) answers; anything else is a 404. Every request is logged as `METHOD target [body]`.
async fn start(routes: Vec<Route>) -> Fake {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let log = Arc::new(Mutex::new(Vec::new()));
    let routes = Arc::new(routes);
    let l = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let (routes, log) = (routes.clone(), l.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let len = head
                    .lines()
                    .filter_map(|l| l.split_once(':'))
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while buf.len() < head_end + len {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = String::from_utf8_lossy(&buf[head_end..]).into_owned();
                let mut first = head.lines().next().unwrap_or("").split(' ');
                let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                log.lock().unwrap().push(format!("{method} {target} {body}").trim_end().to_string());
                let hit = routes.iter().find(|r| r.path == path && r.query.is_none_or(|q| query.contains(q)));
                let (status, bytes) = match hit {
                    Some(r) => (r.status, r.body.clone()),
                    None => (404, b"{}".to_vec()),
                };
                let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/octet-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", bytes.len());
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.write_all(&bytes).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Fake { base, log }
}

fn tz() -> Tz {
    "America/Chicago".parse().unwrap()
}

fn source(fake: &Fake) -> GeminiSource {
    GeminiSource::new(Arc::new(StaticToken("tok".into())), tz(), "Rodion Raskolnikov", &["rodion@example.com".to_string()])
        .with_endpoints(&fake.endpoints())
}

fn candidate(id: &str) -> Candidate {
    Candidate {
        source: SourceName::Gemini,
        id: id.to_string(),
        other_ids: Vec::new(),
        title: "t".into(),
        start: DateTime::parse_from_rfc3339("2026-11-03T16:00:00Z").unwrap(),
        end: None,
        attendees: Vec::new(),
        calendar_event_id: None,
        calendar_hint: None,
        calendar_link_absent: false,
        captured_by_me: None,
        imported: false,
        link: None,
        updated_at: None,
    }
}

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

/// A fake serving one doc: its export and its Docs JSON.
async fn doc_fake(id: &str, export: Vec<u8>, docs_json: &str) -> Fake {
    start(vec![
        route(&format!("/drive/v3/files/{id}/export"), export),
        route(&format!("/docs/v1/documents/{id}"), fixture(docs_json)),
    ])
    .await
}

#[tokio::test]
async fn splits_tabs_into_notes_and_transcript() {
    let export = fixture_str("export_multitab.md");
    let fake = doc_fake("doc3", export.clone().into_bytes(), "docs_3tabs.json").await;
    let f = source(&fake).fetch(&candidate("doc3")).await.unwrap();

    let marker = "## **Weekly Sync 2026/11/03 \\- Transcript**";
    let at = export.find(marker).unwrap();
    // The newline run before the heading belongs to neither side; nothing else is trimmed.
    let notes = f.notes.unwrap();
    assert_eq!(notes, export[..at].trim_end_matches('\n'));
    assert!(notes.ends_with("Nov 3, 2026"), "{notes:?}");
    assert!(notes.starts_with("*Please review Gemini's notes"));
    assert!(notes.contains("## \n\n## **Weekly Sync 2026/11/03**"), "empty heading kept");
    assert!(notes.contains("**Budget review**: the budget is fine.\n\n---\n\n**Hiring plan**"));

    let t = f.transcript.unwrap();
    assert_eq!(t.source, SourceName::Gemini);
    assert_eq!(t.text.as_deref(), Some(&export[at..]));
    assert!(t.text.as_deref().unwrap().starts_with(marker));
    assert_eq!(t.expected_chars, None);
    assert_eq!(t.link.as_deref(), Some("https://docs.google.com/document/d/doc3"));
    assert_eq!(f.content_hash.len(), 64);
}

#[tokio::test]
async fn single_tab_with_transcript_heading() {
    let export = fixture_str("export_single_heading.md");
    let fake = doc_fake("doc1", export.clone().into_bytes(), "docs_1tab.json").await;
    let f = source(&fake).fetch(&candidate("doc1")).await.unwrap();
    let at = export.find("### Transcript").unwrap();
    assert_eq!(f.notes.as_deref(), Some(export[..at].trim_end_matches('\n')));
    assert!(f.notes.as_deref().unwrap().ends_with("The team agreed on the plan."));
    let t = f.transcript.unwrap();
    assert_eq!(t.text.as_deref(), Some("### Transcript\n\n[00:01] Sam: hello there\n[00:05] Rodion: hi\n"));
    assert_eq!(t.link.as_deref(), Some("https://docs.google.com/document/d/doc1"));
}

#[tokio::test]
async fn no_transcript_tab_all_notes() {
    let export = fixture_str("export_notes_only.md");
    let fake = doc_fake("doc2", export.clone().into_bytes(), "docs_2tabs.json").await;
    let f = source(&fake).fetch(&candidate("doc2")).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some(export.as_str()), "whole export, untouched, trailing newline included");
    assert!(f.transcript.is_none());
}

#[tokio::test]
async fn stub_doc_ignored() {
    let fake = doc_fake("docs", fixture("export_stub.md"), "docs_3tabs.json").await;
    let f = source(&fake).fetch(&candidate("docs")).await.unwrap();
    assert_eq!(f.notes, None);
    assert!(f.transcript.is_none());
    assert!(f.signals.is_empty());
}

#[tokio::test]
async fn shortcut_resolves_and_dedupes() {
    let fake = start(vec![
        Route { path: "/drive/v3/files".into(), query: Some("pageToken=page2"), status: 200, body: fixture("drive_list_2.json") },
        route("/drive/v3/files", fixture("drive_list_1.json")),
    ])
    .await;
    let got = source(&fake).list(utc("2026-11-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap();
    let ids: Vec<&str> = got.iter().map(|c| c.id.as_str()).collect();
    // doc3 once (a real row and a shortcut point at it); doc1 only through a shortcut target;
    // out-of-range and undated titles dropped; newest first.
    assert_eq!(ids, vec!["doc-odd", "doc1", "doc3"]);

    let doc3 = got.iter().find(|c| c.id == "doc3").unwrap();
    assert_eq!(doc3.title, "Weekly Sync");
    assert_eq!(doc3.link.as_deref(), Some("https://docs.google.com/document/d/doc3"));
    assert_eq!(doc3.updated_at, Some(DateTime::parse_from_rfc3339("2026-11-03T18:00:00Z").unwrap()), "the real doc's time, not the shortcut's");
    let doc1 = got.iter().find(|c| c.id == "doc1").unwrap();
    assert_eq!(doc1.start, DateTime::parse_from_rfc3339("2026-11-04T19:30:00Z").unwrap(), "EST is -05");
    assert_eq!(doc1.updated_at, None, "a shortcut's modifiedTime says nothing about its target");
    let odd = got.iter().find(|c| c.id == "doc-odd").unwrap();
    assert_eq!(odd.start, DateTime::parse_from_rfc3339("2026-11-10T16:00:00Z").unwrap(), "unknown zone falls back to config tz (CST)");
    assert!(got.iter().all(|c| c.source == SourceName::Gemini && c.end.is_none()));

    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    assert!(reqs.iter().all(|r| r.starts_with("GET ")));
    let first = url::Url::parse(&format!("http://x{}", reqs[0].split(' ').nth(1).unwrap())).unwrap();
    let get = |k: &str| first.query_pairs().find(|(key, _)| key == k).map(|(_, v)| v.into_owned());
    assert_eq!(get("corpora").as_deref(), Some("allDrives"));
    assert_eq!(get("includeItemsFromAllDrives").as_deref(), Some("true"));
    assert_eq!(get("supportsAllDrives").as_deref(), Some("true"));
    let q = get("q").unwrap();
    assert!(q.contains("name contains 'Notes by Gemini'"), "{q}");
    assert!(q.contains("mimeType='application/vnd.google-apps.document'"), "{q}");
    assert!(q.contains("trashed=false"), "{q}");
    assert!(q.contains("modifiedTime >= '2026-11-01T00:00:00Z'"), "{q}");
}

#[test]
fn title_time_with_pdt_matches_event() {
    let (title, start) = parse_title("Weekly Sync - 2026/11/03 09:00 PDT - Notes by Gemini", tz()).unwrap();
    assert_eq!(title, "Weekly Sync");
    assert_eq!(start, DateTime::parse_from_rfc3339("2026-11-03T16:00:00Z").unwrap());
    assert_eq!(start.with_timezone(&Utc).to_rfc3339(), "2026-11-03T16:00:00+00:00");
    // Titles may themselves contain " - ".
    let (title, _) = parse_title("A - B - 2026/01/05 10:00 GMT - Notes by Gemini", tz()).unwrap();
    assert_eq!(title, "A - B");
    for (abbr, hours) in [("PST", -8), ("MST", -7), ("MDT", -6), ("CST", -6), ("CDT", -5), ("EST", -5), ("EDT", -4), ("UTC", 0), ("BST", 1), ("CET", 1), ("CEST", 2)] {
        let (_, s) = parse_title(&format!("x - 2026/06/01 12:00 {abbr} - Notes by Gemini"), tz()).unwrap();
        assert_eq!(s.offset().local_minus_utc(), hours * 3600, "{abbr}");
    }
    let (_, s) = parse_title("x - 2026/06/01 12:00 GMT+01:00 - Notes by Gemini", tz()).unwrap();
    assert_eq!(s.offset().local_minus_utc(), 3600);
    assert!(parse_title("Not a gemini title", tz()).is_none());
}

#[tokio::test]
async fn invited_line_not_attendee() {
    let fake = doc_fake("d", fixture("export_invited.md"), "docs_2tabs.json").await;
    let f = source(&fake).fetch(&candidate("d")).await.unwrap();
    assert!(f.signals.is_empty(), "Invited is not attending: {:?}", f.signals);
    let names: Vec<_> = f.participants.iter().filter_map(|p| p.name.as_deref()).collect();
    assert_eq!(names, vec!["Sam Rivera", "Pat Lee"], "only the Attendees line counts");
}

#[tokio::test]
async fn attendees_line_sets_signal() {
    let fake = doc_fake("d", fixture("export_attendees.md"), "docs_2tabs.json").await;
    let f = source(&fake).fetch(&candidate("d")).await.unwrap();
    assert_eq!(f.signals, vec![Signal::GeminiAttendee]);
    assert_eq!(f.participants.len(), 3);
    assert_eq!(f.participants[0].email.as_deref(), Some("rodion@example.com"));
    assert_eq!(f.participants[0].name.as_deref(), Some("Rodion Raskolnikov"));
    assert_eq!(f.participants[1].name.as_deref(), Some("Sam Rivera"));
    assert_eq!(f.participants[2].email.as_deref(), Some("jo@example.com"));
}

#[tokio::test]
async fn export_bytes_preserved() {
    let export = fixture("export_multitab.md");
    let fake = doc_fake("doc3", export.clone(), "docs_3tabs.json").await;
    let f = source(&fake).fetch(&candidate("doc3")).await.unwrap();
    let notes = f.notes.unwrap();
    let transcript = f.transcript.unwrap().text.unwrap();
    assert!(notes.contains("Café planning: décisions made ✅ 🚀 — naïve “quotes” stay as-is."));
    assert!(transcript.contains("Hi everyone — ça va? 😀"));
    // Notes + the separator newlines + transcript is the export, byte for byte.
    let sep = export.len() - notes.len() - transcript.len();
    assert!(sep >= 2, "separator is the newline run before the heading");
    let mut joined = notes.into_bytes();
    joined.extend(std::iter::repeat_n(b'\n', sep));
    joined.extend(transcript.into_bytes());
    assert_eq!(joined, export);
}

#[tokio::test]
async fn transcript_tab_without_heading_is_an_error_not_a_dump() {
    let fake = doc_fake("d", fixture("export_tab_no_heading.md"), "docs_3tabs.json").await;
    let err = source(&fake).fetch(&candidate("d")).await.unwrap_err();
    assert!(matches!(err, SourceError::Failed(_)), "per-doc problem, not source-wide: {err:?}");
}

#[tokio::test]
async fn errors_are_content_free() {
    let fake = start(vec![
        Route { path: "/drive/v3/files/d/export".into(), query: None, status: 500, body: b"SECRET-MEETING-CONTENT".to_vec() },
        Route { path: "/drive/v3/files".into(), query: None, status: 403, body: b"SECRET-MEETING-CONTENT".to_vec() },
    ])
    .await;
    let src = source(&fake);
    let e1 = src.fetch(&candidate("d")).await.unwrap_err();
    let e2 = src.list(utc("2026-11-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap_err();
    for e in [&e1, &e2] {
        let shown = format!("{e} {e:?}");
        assert!(!shown.contains("SECRET"), "leaked: {shown}");
        assert!(!shown.contains("127.0.0.1"), "leaked url: {shown}");
    }
    assert_eq!(e1, SourceError::Unavailable("google drive files.export: HTTP 500".into()), "a 5xx is an outage, source-wide");
    assert_eq!(e2, SourceError::Unavailable("google drive files.list: HTTP 403".into()));
}

#[tokio::test]
async fn calendar_attachment_docs_join_the_list_and_unreadable_ones_are_skipped() {
    let one = serde_json::json!({
        "files": [], "nextPageToken": null
    })
    .to_string()
    .into_bytes();
    let doc = br#"{"id":"att1","name":"Standup - 2026/11/05 08:00 PST - Notes by Gemini","mimeType":"application/vnd.google-apps.document","modifiedTime":"2026-11-05T17:00:00Z"}"#.to_vec();
    let fake = start(vec![
        route("/drive/v3/files", one),
        route("/drive/v3/files/att1", doc),
        Route { path: "/drive/v3/files/att2".into(), query: None, status: 404, body: b"nope".to_vec() },
    ])
    .await;
    let src = source(&fake);
    src.add_calendar_docs(["att1".to_string(), "att2".to_string(), "att1".to_string()]);
    let got = src.list(utc("2026-11-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "att1");
    assert_eq!(got[0].start, DateTime::parse_from_rfc3339("2026-11-05T16:00:00Z").unwrap());
    assert!(got[0].updated_at.is_some());
}

#[tokio::test]
async fn only_get_requests_reach_drive_and_docs() {
    let fake = doc_fake("doc3", fixture("export_multitab.md"), "docs_3tabs.json").await;
    source(&fake).fetch(&candidate("doc3")).await.unwrap();
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs.iter().all(|r| r.starts_with("GET ")), "{reqs:?}");
    assert!(reqs[0].contains("/drive/v3/files/doc3/export?mimeType=text%2Fmarkdown"), "{reqs:?}");
    assert!(reqs[1].contains("/docs/v1/documents/doc3?includeTabsContent=true"), "{reqs:?}");
}

fn calendar(fake: &Fake) -> GoogleCalendar {
    GoogleCalendar::with_endpoints(Arc::new(StaticToken("tok".into())), tz(), &fake.endpoints())
}

#[tokio::test]
async fn calendar_self_response_and_gemini_ids() {
    let fake = start(vec![
        Route { path: "/calendar/v3/calendars/primary/events".into(), query: Some("pageToken=ev2"), status: 200, body: fixture("events_2.json") },
        route("/calendar/v3/calendars/primary/events", fixture("events_1.json")),
    ])
    .await;
    let events = calendar(&fake).events(utc("2026-11-01T00:00:00Z"), utc("2026-12-01T00:00:00Z")).await.unwrap();
    let keys: Vec<&str> = events.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, vec!["abc123_20261103T160000Z", "allday1_20261130", "solo1"], "cancelled skipped, both pages read");

    let e = &events[0];
    assert_eq!(e.title, "Weekly Sync");
    assert_eq!(e.self_response.as_deref(), Some("tentative"));
    assert_eq!(e.gemini_doc_ids, vec!["doc3".to_string()], "only the Notes by Gemini attachment");
    assert_eq!(e.meeting_link.as_deref(), Some("https://meet.example.com/abc-defg-hij"), "video entry point");
    assert!(!e.all_day);
    assert_eq!(e.start, DateTime::parse_from_rfc3339("2026-11-03T16:00:00Z").unwrap());
    assert_eq!(e.organizer.as_ref().unwrap().email.as_deref(), Some("sam@example.com"));
    assert_eq!(e.attendees.len(), 3);
    assert_eq!(e.attendees[2].response.as_deref(), Some("needsAction"));
    assert_eq!(e.attendees[2].name, None);

    let a = &events[1];
    assert!(a.all_day);
    assert_eq!(a.self_response.as_deref(), Some("declined"), "declined events are kept");
    assert_eq!(a.meeting_link.as_deref(), Some("https://meet.google.com/xyz-abcd-efg"), "hangoutLink wins");
    // Midnight to midnight in the config zone (CST, -06).
    assert_eq!(a.start, DateTime::parse_from_rfc3339("2026-11-30T00:00:00-06:00").unwrap());
    assert_eq!(a.end, DateTime::parse_from_rfc3339("2026-12-01T00:00:00-06:00").unwrap());

    let s = &events[2];
    assert_eq!(s.title, "(no title)");
    assert_eq!(s.self_response, None);
    assert!(s.organizer.is_some() && s.attendees.is_empty() && s.gemini_doc_ids.is_empty());

    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    for k in ["singleEvents=true", "orderBy=startTime", "timeMin=2026-11-01T00%3A00%3A00Z", "timeMax=2026-12-01T00%3A00%3A00Z"] {
        assert!(reqs[0].contains(k), "{k} in {}", reqs[0]);
    }
    assert!(reqs[1].contains("pageToken=ev2"));
    assert!(reqs.iter().all(|r| r.starts_with("GET ")));
}

fn client_file(dir: &Path, json: &str) -> PathBuf {
    let p = dir.join("client.json");
    std::fs::write(&p, json).unwrap();
    p
}

const CLIENT: &str = r#"{"installed":{"client_id":"cid.apps.example","client_secret":"shh","redirect_uris":["http://localhost"]}}"#;

#[tokio::test]
async fn refresh_returns_access_token_and_sends_no_secret_in_url() {
    let dir = tempfile::tempdir().unwrap();
    let cf = client_file(dir.path(), CLIENT);
    let fake = start(vec![route("/token", br#"{"access_token":"at-1","expires_in":3599,"token_type":"Bearer"}"#.to_vec())]).await;
    let at = google::refresh_with(&cf, &fake.endpoints().token, "rt-1").await.unwrap();
    assert_eq!(at, "at-1");
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].starts_with("POST /token "), "{reqs:?}");
    for k in ["grant_type=refresh_token", "refresh_token=rt-1", "client_id=cid.apps.example", "client_secret=shh"] {
        assert!(reqs[0].contains(k), "{k}");
    }
}

#[tokio::test]
async fn refresh_rejected_means_sign_in_again_without_leaking_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let cf = client_file(dir.path(), CLIENT);
    for (status, body) in [(400, r#"{"error":"invalid_grant","error_description":"SECRET-MEETING-CONTENT"}"#), (401, "SECRET-MEETING-CONTENT")] {
        let fake = start(vec![Route { path: "/token".into(), query: None, status, body: body.as_bytes().to_vec() }]).await;
        let err = google::refresh_with(&cf, &fake.endpoints().token, "rt-1").await.unwrap_err();
        assert!(err.is::<GoogleReconnect>(), "status {status}: {err:#}");
        assert!(!format!("{err:#}").contains("SECRET"));
    }
    let fake = start(vec![Route { path: "/token".into(), query: None, status: 500, body: b"SECRET".to_vec() }]).await;
    let err = google::refresh_with(&cf, &fake.endpoints().token, "rt-1").await.unwrap_err();
    assert!(!err.is::<GoogleReconnect>());
    assert_eq!(format!("{err:#}"), "Google token endpoint failed with status 500");
}

#[test]
fn client_file_must_be_a_desktop_client() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(google::ClientFile::load(&client_file(dir.path(), CLIENT)).unwrap().client_id, "cid.apps.example");
    let web = client_file(dir.path(), r#"{"web":{"client_id":"x"}}"#);
    assert!(google::ClientFile::load(&web).is_err());
}

#[tokio::test]
async fn one_bad_doc_fails_alone_and_source_wide_problems_stay_unavailable() {
    let fake = start(vec![
        Route { path: "/drive/v3/files/gone/export".into(), query: None, status: 404, body: b"SECRET".to_vec() },
        route("/drive/v3/files/doc3/export", fixture("export_multitab.md")),
        route("/docs/v1/documents/doc3", fixture("docs_3tabs.json")),
        Route { path: "/drive/v3/files/nodocs/export".into(), query: None, status: 200, body: b"x".to_vec() },
        Route { path: "/docs/v1/documents/nodocs".into(), query: None, status: 403, body: b"SECRET".to_vec() },
        Route { path: "/drive/v3/files/badutf/export".into(), query: None, status: 200, body: vec![0xff, 0xfe] },
    ])
    .await;
    let src = source(&fake);
    assert_eq!(src.fetch(&candidate("gone")).await.unwrap_err(), SourceError::Failed("google drive files.export: HTTP 404".into()));
    assert_eq!(src.fetch(&candidate("nodocs")).await.unwrap_err(), SourceError::Failed("google docs documents.get: HTTP 403".into()));
    assert!(matches!(src.fetch(&candidate("badutf")).await.unwrap_err(), SourceError::Failed(_)));
    assert!(src.fetch(&candidate("doc3")).await.unwrap().transcript.is_some(), "other docs still fetch");

    // Transport failure (nothing listening) and a 401 are source-wide.
    let dead = GeminiSource::new(Arc::new(StaticToken("t".into())), tz(), "", &[]).with_endpoints(&Endpoints::local("http://127.0.0.1:1"));
    assert!(matches!(dead.fetch(&candidate("doc3")).await.unwrap_err(), SourceError::Unavailable(_)));
    let unauth = start(vec![Route { path: "/drive/v3/files/doc3/export".into(), query: None, status: 401, body: vec![] }]).await;
    assert!(matches!(source(&unauth).fetch(&candidate("doc3")).await.unwrap_err(), SourceError::Unavailable(_)));
}

#[tokio::test]
async fn fallback_prefers_the_last_transcript_heading() {
    let export = "## **Sync 2026/11/03**\n\n### Review of the Transcript\n\nNotes mention it.\n\n## **Sync 2026/11/03 \\- Transcript**\n\n**Sam:** hello\n";
    let fake = doc_fake("d", export.as_bytes().to_vec(), "docs_3tabs.json").await;
    let f = source(&fake).fetch(&candidate("d")).await.unwrap();
    assert!(f.notes.as_deref().unwrap().ends_with("Notes mention it."));
    assert_eq!(f.transcript.unwrap().text.as_deref(), Some("## **Sync 2026/11/03 \\- Transcript**\n\n**Sam:** hello\n"));
}

#[tokio::test]
async fn shortcuts_to_non_docs_are_skipped() {
    let list = r#"{"files":[
      {"id":"s1","name":"A - 2026/11/03 09:00 PST - Notes by Gemini","mimeType":"application/vnd.google-apps.shortcut","shortcutDetails":{"targetId":"pdf1","targetMimeType":"application/pdf"}},
      {"id":"s2","name":"B - 2026/11/03 10:00 PST - Notes by Gemini","mimeType":"application/vnd.google-apps.shortcut","shortcutDetails":{"targetId":"doc9","targetMimeType":"application/vnd.google-apps.document"}}]}"#;
    let fake = start(vec![route("/drive/v3/files", list.as_bytes().to_vec())]).await;
    let got = source(&fake).list(utc("2026-11-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap();
    assert_eq!(got.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["doc9"]);
    let req = fake.requests().remove(0);
    assert!(req.contains("shortcutDetails%28targetId%2CtargetMimeType%29"), "{req}");
}

#[tokio::test]
async fn all_day_event_on_a_dst_gap_day_is_kept() {
    // America/Santiago: clocks jump from 00:00 to 01:00 on 2026-09-06, so local midnight does not exist.
    let ev = r#"{"items":[{"id":"gap1","summary":"Holiday","start":{"date":"2026-09-06"},"end":{"date":"2026-09-07"}}]}"#;
    let fake = start(vec![route("/calendar/v3/calendars/primary/events", ev.as_bytes().to_vec())]).await;
    let cal = GoogleCalendar::with_endpoints(Arc::new(StaticToken("t".into())), "America/Santiago".parse().unwrap(), &fake.endpoints());
    let events = cal.events(utc("2026-09-01T00:00:00Z"), utc("2026-09-30T00:00:00Z")).await.unwrap();
    assert_eq!(events.len(), 1, "not dropped");
    assert!(events[0].all_day);
    assert_eq!(events[0].start, DateTime::parse_from_rfc3339("2026-09-06T01:00:00-03:00").unwrap(), "first valid instant after the gap");
}

#[tokio::test]
async fn owner_match_is_exact_not_substring() {
    let notes = "## **Standup 2026/11/07**\n\nAttendees: devrodion@example.com, Rodion Raskolnikov Jr, Sam\n";
    let fake = doc_fake("d", notes.as_bytes().to_vec(), "docs_2tabs.json").await;
    let f = source(&fake).fetch(&candidate("d")).await.unwrap();
    assert!(f.signals.is_empty(), "{:?}", f.signals);
    assert_eq!(f.participants.len(), 3);
    // Exact email (any case) and whole name still match.
    for line in ["RODION@Example.com, Sam", "rodion raskolnikov, Sam", "Sam <rodion@example.com>"] {
        let n = format!("## **S 2026/11/07**\n\n**Participants:** {line}\n");
        let fake = doc_fake("d", n.into_bytes(), "docs_2tabs.json").await;
        let f = source(&fake).fetch(&candidate("d")).await.unwrap();
        assert_eq!(f.signals, vec![Signal::GeminiAttendee], "{line}");
    }
}

#[tokio::test]
async fn per_doc_status_and_reason_decide_failed_or_unavailable() {
    let reason = |r: &str| format!(r#"{{"error":{{"code":403,"message":"SECRET","errors":[{{"reason":"{r}","message":"SECRET"}}]}}}}"#);
    let detail = r#"{"error":{"code":403,"status":"PERMISSION_DENIED","message":"SECRET","details":[{"reason":"RATE_LIMIT_EXCEEDED"}]}}"#;
    let mut routes = vec![Route { path: "/drive/v3/files/e503/export".into(), query: None, status: 503, body: b"SECRET".to_vec() }];
    for (id, body) in [
        ("rate", reason("rateLimitExceeded")),
        ("user", reason("userRateLimitExceeded")),
        ("scope", reason("insufficientScopes")),
        ("off", reason("accessNotConfigured")),
        ("forbid", reason("forbidden")),
        ("size", reason("exportSizeLimitExceeded")),
        ("cannot", reason("cannotExportFile")),
        ("unknown", reason("somethingNew")),
        ("detail", detail.to_string()),
        ("nobody", "not json SECRET".to_string()),
    ] {
        routes.push(Route { path: format!("/drive/v3/files/{id}/export"), query: None, status: 403, body: body.into_bytes() });
    }
    let fake = start(routes).await;
    let src = source(&fake);
    let mut got = Vec::new();
    for id in ["e503", "rate", "user", "scope", "off", "forbid", "size", "cannot", "unknown", "detail", "nobody"] {
        let e = src.fetch(&candidate(id)).await.unwrap_err();
        assert!(!format!("{e:?}").contains("SECRET"), "leaked: {e:?}");
        got.push((id, matches!(e, SourceError::Failed(_))));
    }
    assert_eq!(
        got,
        vec![("e503", false), ("rate", false), ("user", false), ("scope", false), ("off", false), ("forbid", true), ("size", true), ("cannot", true), ("unknown", true), ("detail", false), ("nobody", true)]
    );
}

#[tokio::test]
async fn calendar_attachment_errors_use_the_same_boundary() {
    let empty = br#"{"files":[]}"#.to_vec();
    let ok = br#"{"id":"att1","name":"Standup - 2026/11/05 08:00 PST - Notes by Gemini","mimeType":"application/vnd.google-apps.document","modifiedTime":"2026-11-05T17:00:00Z"}"#.to_vec();
    let rate = br#"{"error":{"errors":[{"reason":"rateLimitExceeded","message":"SECRET"}]}}"#.to_vec();
    let forbidden = br#"{"error":{"errors":[{"reason":"forbidden"}]}}"#.to_vec();
    let fake = start(vec![
        route("/drive/v3/files", empty),
        route("/drive/v3/files/att1", ok),
        Route { path: "/drive/v3/files/gone".into(), query: None, status: 404, body: b"x".to_vec() },
        Route { path: "/drive/v3/files/priv".into(), query: None, status: 403, body: forbidden },
        Route { path: "/drive/v3/files/rate".into(), query: None, status: 403, body: rate },
        Route { path: "/drive/v3/files/down".into(), query: None, status: 503, body: b"x".to_vec() },
        Route { path: "/drive/v3/files/auth".into(), query: None, status: 401, body: b"x".to_vec() },
    ])
    .await;
    let range = (utc("2026-11-01T00:00:00Z"), utc("2026-12-31T00:00:00Z"));
    let src = source(&fake);
    src.add_calendar_docs(["gone".to_string(), "priv".to_string(), "att1".to_string()]);
    let got = src.list(range.0, range.1).await.unwrap();
    assert_eq!(got.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["att1"], "404 and per-file 403 skip only that doc");
    for bad in ["rate", "down", "auth"] {
        let src = source(&fake);
        src.add_calendar_docs([bad.to_string(), "att1".to_string()]);
        let err = src.list(range.0, range.1).await.unwrap_err();
        assert!(matches!(err, SourceError::Unavailable(_)), "{bad}: {err:?}");
        assert!(!format!("{err:?}").contains("SECRET"));
    }
}
