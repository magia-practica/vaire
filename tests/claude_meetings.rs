use std::path::Path;

use chrono::{DateTime, Utc};
use vaire::model::{Signal, SourceName};
use vaire::sources::claude_meetings::{parse_inbox_file, ClaudeMeetingsInbox};
use vaire::sources::{Source, SourceError};

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

const EXAMPLE: &str = r#"{"project_uuid":"p1","notes_doc_uuid":"u1","calendar_event_id":"abc_20261202T180000Z",
"title":"Sync","start":"2026-12-02T10:00:00-08:00","end":"2026-12-02T10:30:00-08:00","state":"done",
"attended":true,"summary":"Summary text","decisions":["Ship it"],"action_items":["Write docs","Test"],
"meeting_url":"https://example.com/m/1","attendees":[{"name":"Ada","email":"ada@example.com"}],
"updated_at":"2026-12-02T11:00:00-08:00","exported_at":"2026-12-02T12:00:00-08:00"}"#;

fn put(root: &Path, name: &str, body: &str) {
    let dir = root.join("inbox/claude-meetings");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), body).unwrap();
}

fn window() -> (DateTime<Utc>, DateTime<Utc>) {
    (utc("2026-12-02T00:00:00Z"), utc("2026-12-03T00:00:00Z"))
}

#[test]
fn example_parses() {
    let f = parse_inbox_file(EXAMPLE).unwrap();
    assert_eq!(f.notes_doc_uuid, "u1");
    assert_eq!(f.project_uuid, "p1");
    assert_eq!(f.action_items.len(), 2);
    assert!(f.attended);
}

#[tokio::test]
async fn missing_inbox_is_empty() {
    let d = tempfile::tempdir().unwrap();
    let (a, b) = window();
    assert!(ClaudeMeetingsInbox::new(d.path()).list(a, b).await.unwrap().is_empty());
}

#[tokio::test]
async fn lists_candidate_fields_and_filters_range_inclusive() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "u1.json", EXAMPLE);
    let inbox = ClaudeMeetingsInbox::new(d.path());
    let c = inbox.list(utc("2026-12-02T18:00:00Z"), utc("2026-12-02T18:00:00Z")).await.unwrap();
    assert_eq!(c.len(), 1);
    let c = &c[0];
    assert_eq!(c.source, SourceName::ClaudeMeetings);
    assert_eq!(c.id, "u1");
    assert_eq!(c.calendar_event_id.as_deref(), Some("abc_20261202T180000Z"));
    assert_eq!(c.link.as_deref(), Some("https://example.com/m/1"));
    assert_eq!(c.attendees[0].email.as_deref(), Some("ada@example.com"));
    assert!(c.end.is_some() && c.updated_at.is_some());
    assert!(!c.imported && c.captured_by_me.is_none() && c.calendar_hint.is_none());
    assert!(inbox.list(utc("2026-12-02T18:00:01Z"), utc("2026-12-03T00:00:00Z")).await.unwrap().is_empty());
    assert!(inbox.list(utc("2026-12-01T00:00:00Z"), utc("2026-12-02T17:59:59Z")).await.unwrap().is_empty());
}

#[tokio::test]
async fn ignores_non_json_and_cursor() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "u1.json", EXAMPLE);
    put(d.path(), ".cursor", "garbage");
    put(d.path(), "notes.txt", "garbage");
    put(d.path(), "u1.json.bak", EXAMPLE);
    let (a, b) = window();
    assert_eq!(ClaudeMeetingsInbox::new(d.path()).list(a, b).await.unwrap().len(), 1);
}

#[tokio::test]
async fn malformed_file_is_skipped_not_unavailable_and_fails_only_its_own_fetch() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "u1.json", EXAMPLE);
    put(d.path(), "bad.json", "{ secret meeting words");
    let (a, b) = window();
    let inbox = ClaudeMeetingsInbox::new(d.path());
    let list = inbox.list(a, b).await.unwrap();
    assert_eq!(list.len(), 1);
    // The listed file goes bad before its fetch: Failed for that meeting, content-free.
    put(d.path(), "u1.json", "{ secret meeting words");
    match inbox.fetch(&list[0]).await {
        Err(SourceError::Failed(m)) => assert!(!m.contains("secret")),
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[tokio::test]
async fn filename_must_match_uuid() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "other.json", EXAMPLE);
    let (a, b) = window();
    assert!(ClaudeMeetingsInbox::new(d.path()).list(a, b).await.unwrap().is_empty());
}

#[tokio::test]
async fn notes_format_transcript_link_and_signal() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "u1.json", EXAMPLE);
    let (a, b) = window();
    let inbox = ClaudeMeetingsInbox::new(d.path());
    let c = inbox.list(a, b).await.unwrap().remove(0);
    let f = inbox.fetch(&c).await.unwrap();
    assert_eq!(
        f.notes.as_deref(),
        Some("Summary text\n\n### Decisions\n\n- Ship it\n\n### Action items\n\n- Write docs\n- Test")
    );
    let t = f.transcript.unwrap();
    assert_eq!((t.source, t.text, t.expected_chars, t.link.as_deref()),
        (SourceName::ClaudeMeetings, None, None, Some("https://example.com/m/1")));
    assert_eq!(f.signals, vec![Signal::ClaudeMeetingsAttended]);
    assert_eq!(f.participants[0].name.as_deref(), Some("Ada"));
    assert_eq!(f.content_hash.len(), 64);
}

#[tokio::test]
async fn empty_lists_add_no_sections_and_unattended_has_no_signal() {
    let d = tempfile::tempdir().unwrap();
    let body = EXAMPLE
        .replace(r#"["Ship it"]"#, "[]")
        .replace(r#"["Write docs","Test"]"#, "[]")
        .replace(r#""attended":true"#, r#""attended":false"#);
    put(d.path(), "u1.json", &body);
    let (a, b) = window();
    let inbox = ClaudeMeetingsInbox::new(d.path());
    let c = inbox.list(a, b).await.unwrap().remove(0);
    let f = inbox.fetch(&c).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some("Summary text"));
    assert!(f.signals.is_empty());
}

#[tokio::test]
async fn live_meeting_is_pending() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "u1.json", &EXAMPLE.replace(r#""state":"done""#, r#""state":"live""#));
    let (a, b) = window();
    let inbox = ClaudeMeetingsInbox::new(d.path());
    let c = inbox.list(a, b).await.unwrap().remove(0);
    assert_eq!(inbox.fetch(&c).await.unwrap_err(), SourceError::Pending);
}

#[tokio::test]
async fn no_meeting_url_means_no_transcript() {
    let d = tempfile::tempdir().unwrap();
    put(d.path(), "u1.json", &EXAMPLE.replace(r#""meeting_url":"https://example.com/m/1""#, r#""meeting_url":null"#));
    let (a, b) = window();
    let inbox = ClaudeMeetingsInbox::new(d.path());
    let c = inbox.list(a, b).await.unwrap().remove(0);
    let f = inbox.fetch(&c).await.unwrap();
    assert!(f.transcript.is_none());
    assert!(f.notes.is_some());
}

#[tokio::test]
async fn project_level_session_id_is_accepted() {
    // The exporter names sessions `<project_uuid>_<UTC start>` when Claude Meetings
    // returns no per-session notes docs. The id is opaque and must round-trip.
    let id = "0190f00d-0000-7000-8000-000000000001_20261202T180000Z";
    let d = tempfile::tempdir().unwrap();
    put(d.path(), &format!("{id}.json"), &EXAMPLE.replace("\"u1\"", &format!("\"{id}\"")));
    let (a, b) = window();
    let c = ClaudeMeetingsInbox::new(d.path()).list(a, b).await.unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].id, id);
}
