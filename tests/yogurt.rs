use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use vaire::model::{Signal, SourceName};
use vaire::sources::yogurt::YogurtSource;
use vaire::sources::{Candidate, Source, SourceError};

fn python() -> PathBuf {
    for name in ["python3", "python"] {
        // Require a successful run: on Windows `python3` can be the Microsoft Store
        // placeholder, which starts but exits non-zero.
        let ok = std::process::Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            return PathBuf::from(name);
        }
    }
    panic!("no python interpreter found");
}

fn source(log: Option<&Path>, page: usize) -> YogurtSource {
    source_env(log, page, &[])
}

fn source_env(log: Option<&Path>, page: usize, extra: &[(&str, &str)]) -> YogurtSource {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_yogurt.py");
    let mut env = vec![("VAIRE_FAKE_YOGURT_PAGE".to_string(), page.to_string())];
    env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    if let Some(l) = log {
        env.push(("VAIRE_FAKE_MCP_LOG".to_string(), l.to_str().unwrap().to_string()));
    }
    YogurtSource::with_command(python(), vec![script.to_str().unwrap().to_string()], env)
}

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

async fn find(src: &YogurtSource, id: &str) -> Candidate {
    let all = src.list(utc("2026-11-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap();
    all.into_iter().find(|c| c.id == id).unwrap_or_else(|| panic!("no {id}"))
}

#[tokio::test]
async fn lists_and_pages_back() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls.log");
    let src = source(Some(&log), 2);
    let got = src.list(utc("2026-12-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap();
    let ids: Vec<&str> = got.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["m4", "m3", "m2"], "only meetings inside the range, newest first");

    let logged = std::fs::read_to_string(&log).unwrap();
    let lists: Vec<serde_json::Value> = logged
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["tool"] == "list_meetings")
        .collect();
    assert_eq!(lists.len(), 2, "log: {logged}");
    assert_eq!(lists[0]["args"]["limit"], 100);
    assert!(lists[0]["args"].get("before").is_none());
    assert_eq!(lists[1]["args"]["before"], "2026-12-03T10:00:00.000Z");

    let m2 = got.iter().find(|c| c.id == "m2").unwrap();
    assert_eq!(m2.source, SourceName::Yogurt);
    assert_eq!(m2.title, "Standup");
    assert_eq!(m2.start, DateTime::parse_from_rfc3339("2026-12-02T18:33:43.948Z").unwrap());
    assert!(m2.end.is_some());
    assert_eq!(m2.attendees.len(), 2);
    assert_eq!(m2.attendees[1].name.as_deref(), Some("Sam"));
    assert_eq!(m2.attendees[1].email, None);
    let (t, s) = m2.calendar_hint.clone().unwrap();
    assert_eq!(t, "Team standup");
    assert_eq!(s, DateTime::parse_from_rfc3339("2026-12-02T18:30:00Z").unwrap());
}

#[tokio::test]
async fn imported_flag_from_imported_field() {
    // Every finished row has "recording": false; only "imported": true marks an import.
    let src = source(None, 100);
    assert!(!find(&src, "m2").await.imported);
    assert!(!find(&src, "m4").await.imported);
    assert!(find(&src, "m3").await.imported);
    assert!(find(&src, "m1").await.end.is_none());
}

#[tokio::test]
async fn notes_join_my_notes() {
    let src = source(None, 100);
    let f = src.fetch(&find(&src, "m2").await).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some("Summary text\n\n### My notes (Yogurt)\n\nmy private line"));
    let f = src.fetch(&find(&src, "m3").await).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some("Only summary"));
    assert_eq!(f.participants.len(), 1);
}

#[tokio::test]
async fn transcript_text_exact() {
    let src = source(None, 100);
    let f = src.fetch(&find(&src, "m2").await).await.unwrap();
    let t = f.transcript.unwrap();
    assert_eq!(t.source, SourceName::Yogurt);
    assert_eq!(t.text.as_deref(), Some("[00:01] Rodion Raskolnikov: hello\n[00:05] Sam: hi there\n"));
    assert_eq!((t.expected_chars, t.link), (None, None));
    let f = src.fetch(&find(&src, "m3").await).await.unwrap();
    assert_eq!(f.transcript.unwrap().text.as_deref(), Some("[00:00] Sam: no trailing newline"));
}

#[tokio::test]
async fn is_me_sets_spoke_signal() {
    let src = source(None, 100);
    let f = src.fetch(&find(&src, "m2").await).await.unwrap();
    assert_eq!(f.signals, vec![Signal::SpokeInTranscript]);
    let f = src.fetch(&find(&src, "m3").await).await.unwrap();
    assert!(f.signals.is_empty());
    let again = src.fetch(&find(&src, "m3").await).await.unwrap();
    assert_eq!(f.content_hash, again.content_hash);
    // printf 'Only summary\0[00:00] Sam: no trailing newline' | shasum -a 256
    assert_eq!(f.content_hash, "2af1c1613a204ee3def1aed402a2125f3bda9d6671fc995663019f2c1c1c0e9d");
    let other = src.fetch(&find(&src, "m2").await).await.unwrap();
    // printf 'Summary text\n\n### My notes (Yogurt)\n\nmy private line\0<transcript>' | shasum -a 256
    assert_eq!(other.content_hash, "b85b633250d36728eb3a91b74e777bc69b769750fbf2a3fe64325a5983a48ef6");
}

#[tokio::test]
async fn missing_binary_is_unavailable() {
    let src = YogurtSource::new(PathBuf::from("/nonexistent"));
    let err = src.list(utc("2026-12-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap_err();
    assert!(matches!(err, SourceError::Unavailable(_)), "got {err:?}");
}

#[tokio::test]
async fn notes_without_summary_have_no_leading_blank_lines() {
    let src = source(None, 100);
    let f = src.fetch(&find(&src, "m0").await).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some("### My notes (Yogurt)\n\nonly mine"));
    let f = src.fetch(&find(&src, "m2").await).await.unwrap();
    assert!(f.notes.unwrap().starts_with("Summary text\n\n### My notes (Yogurt)"));
}

#[tokio::test]
async fn tool_error_text_is_never_copied() {
    let src = source_env(None, 100, &[
        ("VAIRE_FAKE_YOGURT_FAIL_DETAIL", "m3"),
        ("VAIRE_FAKE_YOGURT_ERROR_TEXT", "SECRET-MEETING-CONTENT"),
    ]);
    let c = find(&src, "m3").await;
    let err = src.fetch(&c).await.unwrap_err();
    assert!(matches!(err, SourceError::Failed(_)), "one meeting's tool error is per-meeting: {err:?}");
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains("SECRET-MEETING-CONTENT"), "leaked: {shown}");
    assert!(shown.contains("get_meeting"), "{shown}");
}

#[tokio::test]
async fn failing_detail_in_list_keeps_candidate_without_hint() {
    let src = source_env(None, 100, &[("VAIRE_FAKE_YOGURT_FAIL_DETAIL", "m2")]);
    let all = src.list(utc("2026-12-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap();
    let ids: Vec<&str> = all.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["m4", "m3", "m2"]);
    let m2 = all.iter().find(|c| c.id == "m2").unwrap();
    assert!(m2.calendar_hint.is_none());
    // A failed detail says nothing about the link: not reported as absent.
    assert!(!m2.calendar_link_absent);
}

#[tokio::test]
async fn calendar_link_absent_only_when_yogurt_reports_no_event() {
    let src = source(None, 100);
    let all = src.list(utc("2026-11-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap();
    let get = |id: &str| all.iter().find(|c| c.id == id).unwrap();
    assert!(!get("m2").calendar_link_absent, "m2 has a calendar_event");
    assert!(get("m0").calendar_link_absent, "m0's calendar_event is null");
}

#[tokio::test]
async fn missing_calendar_event_key_is_not_reported_as_no_link() {
    // Only an explicit `"calendar_event": null` means "no link"; a reply without the key says nothing.
    let src = source_env(None, 100, &[("VAIRE_FAKE_YOGURT_NO_EVENT_KEY", "m0")]);
    let all = src.list(utc("2026-11-01T00:00:00Z"), utc("2026-12-31T00:00:00Z")).await.unwrap();
    let m0 = all.iter().find(|c| c.id == "m0").unwrap();
    assert!(m0.calendar_hint.is_none());
    assert!(!m0.calendar_link_absent);
}

#[tokio::test]
async fn malformed_lines_means_no_signal_but_fetch_succeeds() {
    let good = source(None, 100);
    let c = find(&good, "m2").await;
    let src = source_env(None, 100, &[("VAIRE_FAKE_YOGURT_BAD_LINES", "1")]);
    let f = src.fetch(&c).await.unwrap();
    assert!(f.signals.is_empty());
    assert!(f.notes.is_some());
    assert!(f.transcript.unwrap().text.unwrap().starts_with("[00:01] Rodion"));
}

#[tokio::test]
async fn hung_call_times_out() {
    let good = source(None, 100);
    let c = find(&good, "m2").await;
    let src = source_env(None, 100, &[("VAIRE_FAKE_YOGURT_SLEEP", "5")])
        .with_timeouts(std::time::Duration::from_secs(10), std::time::Duration::from_millis(500));
    let err = src.fetch(&c).await.unwrap_err();
    assert_eq!(err, SourceError::Unavailable("yogurt timed out".into()));
}

#[tokio::test]
async fn malformed_meeting_reply_is_per_meeting_failed() {
    let good = source(None, 100);
    let c = find(&good, "m2").await;
    let src = source_env(None, 100, &[("VAIRE_FAKE_YOGURT_MALFORMED_DETAIL", "m3")]);
    let bad = find(&src, "m3").await;
    let err = src.fetch(&bad).await.unwrap_err();
    assert_eq!(err, SourceError::Failed("yogurt get_meeting: malformed response".into()));
    assert!(src.fetch(&c).await.is_ok(), "other meetings still fetch");
}
