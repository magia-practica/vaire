//! The schema documented in `cloud/claude-meetings.md` must be what the reader accepts.

use chrono::{DateTime, Utc};
use vaire::sources::claude_meetings::{parse_inbox_file, ClaudeMeetingsInbox};
use vaire::sources::Source;

/// The brief's schema example, placeholders replaced by synthetic values of the same types.
const EXAMPLE: &str = r#"{"project_uuid": "5b0c1c3e-0000-4000-8000-000000000001", "notes_doc_uuid": "9d2f7a10-0000-4000-8000-000000000002", "calendar_event_id": null,
 "title": "Weekly sync", "start": "2026-12-02T10:00:00-08:00", "end": "2026-12-02T10:30:00-08:00", "state": "done",
 "attended": true, "summary": "Summary text.", "decisions": ["Ship it"], "action_items": ["Write docs"],
 "meeting_url": null, "attendees": [{"name": "Ada", "email": "ada@example.com"}],
 "updated_at": "2026-12-02T11:00:00-08:00", "exported_at": "2026-12-02T12:00:00-08:00"}"#;

#[test]
fn example_parses() {
    let f = parse_inbox_file(EXAMPLE).unwrap();
    assert_eq!(f.notes_doc_uuid, "9d2f7a10-0000-4000-8000-000000000002");
    assert_eq!(f.calendar_event_id, None);
    assert!(f.end.is_some() && f.updated_at.is_some() && f.meeting_url.is_none());
    assert_eq!(f.attendees.len(), 1);
}

#[tokio::test]
async fn failed_state_yields_no_notes() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("inbox/claude-meetings");
    std::fs::create_dir_all(&dir).unwrap();
    let body = EXAMPLE.replace("\"done\"", "\"failed\"");
    std::fs::write(dir.join("9d2f7a10-0000-4000-8000-000000000002.json"), body).unwrap();
    let inbox = ClaudeMeetingsInbox::new(d.path());
    let from: DateTime<Utc> = "2026-12-01T00:00:00Z".parse().unwrap();
    let to: DateTime<Utc> = "2026-12-04T00:00:00Z".parse().unwrap();
    let cands = inbox.list(from, to).await.unwrap();
    assert_eq!(cands.len(), 1);
    let fetched = inbox.fetch(&cands[0]).await.unwrap();
    assert!(fetched.notes.is_none());
}

#[tokio::test]
async fn marker_files_are_ignored() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("inbox/claude-meetings");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".backfill-complete"), "2026-12-02\n").unwrap();
    std::fs::write(dir.join(".cursor"), "2026-11-01\n").unwrap();
    let from: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
    let to: DateTime<Utc> = "2027-01-01T00:00:00Z".parse().unwrap();
    assert!(ClaudeMeetingsInbox::new(d.path()).list(from, to).await.unwrap().is_empty());
}
