//! Granola adapter tests. All content is synthetic; the MCP is a scripted fake behind `McpCall`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use serde_json::{json, Value};
use vaire::mcp::McpError;
use vaire::model::{Attendee, Signal, SourceName};
use vaire::sources::granola::{GranolaSource, McpCall, GRANOLA_ALLOW};
use vaire::sources::{Candidate, Source, SourceError};

const SEARCH_1: &str = include_str!("fixtures/granola/search_page1.xml");
const SEARCH_2: &str = include_str!("fixtures/granola/search_page2.xml");
const GET_AAA: &str = include_str!("fixtures/granola/get_meeting_AAA111.xml");

type Handler = Box<dyn Fn(&str, &Value) -> Result<String, McpError> + Send + Sync>;

struct Fake {
    handler: Handler,
    calls: Mutex<Vec<(String, Value)>>,
    delay: Duration,
    inflight: AtomicUsize,
    max_inflight: AtomicUsize,
    search_inflight: AtomicUsize,
    max_search: AtomicUsize,
}

impl Fake {
    fn new(handler: impl Fn(&str, &Value) -> Result<String, McpError> + Send + Sync + 'static) -> Arc<Self> {
        Self::with_delay(Duration::ZERO, handler)
    }
    fn with_delay(
        delay: Duration,
        handler: impl Fn(&str, &Value) -> Result<String, McpError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            handler: Box::new(handler),
            calls: Mutex::new(Vec::new()),
            delay,
            inflight: AtomicUsize::new(0),
            max_inflight: AtomicUsize::new(0),
            search_inflight: AtomicUsize::new(0),
            max_search: AtomicUsize::new(0),
        })
    }
    fn calls_to(&self, tool: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|(t, _)| t == tool).map(|(_, a)| a.clone()).collect()
    }
}

#[async_trait]
impl McpCall for Fake {
    async fn call(&self, tool: &str, args: Value) -> Result<String, McpError> {
        self.calls.lock().unwrap().push((tool.to_string(), args.clone()));
        let now = self.inflight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_inflight.fetch_max(now, Ordering::SeqCst);
        let is_search = tool == "search_meetings";
        if is_search {
            let s = self.search_inflight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_search.fetch_max(s, Ordering::SeqCst);
        }
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        let out = (self.handler)(tool, &args);
        if is_search {
            self.search_inflight.fetch_sub(1, Ordering::SeqCst);
        }
        self.inflight.fetch_sub(1, Ordering::SeqCst);
        out
    }
}

fn source(fake: &Arc<Fake>) -> GranolaSource {
    GranolaSource::with_client(fake.clone(), "Owen Example".into(), vec!["owner@example.com".into()])
        .with_rate_wait(Duration::ZERO)
}

fn range() -> (DateTime<Utc>, DateTime<Utc>) {
    (Utc.with_ymd_and_hms(2026, 11, 25, 0, 0, 0).unwrap(), Utc.with_ymd_and_hms(2026, 12, 2, 0, 0, 0).unwrap())
}

fn ids_arg(args: &Value) -> Vec<String> {
    args["meeting_ids"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

fn meeting_el(id: &str, extra: &str, participants: &str) -> String {
    format!(
        "<meeting id=\"{id}\" title=\"Title {id}\" meeting_at=\"2026-11-30T10:00:00-08:00\" created_at=\"2026-11-30T10:00:00-08:00\" updated_at=\"2026-11-30T11:00:00-08:00\" organizer=\"owner@example.com\"{extra}>\n<known_participants>\n{participants}\n</known_participants>\n</meeting>\n"
    )
}

fn search_xml(meetings: &str, cursor: Option<&str>) -> String {
    let pag = match cursor {
        Some(c) => format!("<pagination completion_status=\"has_more\" has_more=\"true\" next_cursor=\"{c}\" total_count=\"9\" />"),
        None => "<pagination completion_status=\"complete\" has_more=\"false\" total_count=\"9\" />".to_string(),
    };
    format!(
        "{pag}\n\n<meetings_data count=\"1\" connected_user_email=\"owner@example.com\" flag_defaults=\"captured_by_me=true listed_as_participant=true is_workspace_visible=false\" url_template=\"https://notes.example.test/d/{{id}}\">\n{meetings}</meetings_data>\n"
    )
}

fn get_meeting_el(id: &str, summary: &str, private: &str, participants: &str) -> String {
    let priv_el = if private.is_empty() {
        "<private_notes status=\"empty\" />".to_string()
    } else {
        format!("<private_notes status=\"ok\">\n{private}\n</private_notes>")
    };
    format!(
        "<meeting id=\"{id}\" title=\"Title {id}\" meeting_at=\"2026-11-30T10:00:00-08:00\" ends_at=\"2026-11-30T10:30:00-08:00\" created_at=\"2026-11-30T10:00:00-08:00\" updated_at=\"2026-11-30T11:00:00-08:00\" url=\"https://notes.example.test/d/{id}\" organizer=\"owner@example.com\">\n<known_participants>\n{participants}\n</known_participants>\n{priv_el}\n<summary>\n{summary}\n</summary>\n<transcript available=\"true\" />\n</meeting>\n"
    )
}

fn get_xml(meetings: &str, omitted: &[&str]) -> String {
    let om = if omitted.is_empty() {
        String::new()
    } else {
        let items: String = omitted.iter().map(|i| format!("<meeting id=\"{i}\" />")).collect();
        format!("<omitted_meetings>{items}</omitted_meetings>\n")
    };
    format!("<connected_user_email>owner@example.com</connected_user_email>\n\n<meetings_data count=\"1\">\n{meetings}</meetings_data>\n{om}")
}

fn transcript_page(text: &str, total: usize, offset: usize, next: Option<usize>) -> String {
    let mut v = json!({"id": "x", "include_timestamps": true, "offset": offset, "total_chars": total, "transcript": text, "truncated": next.is_some()});
    if let Some(n) = next {
        v["next_offset"] = json!(n);
    }
    v.to_string()
}

fn candidate(id: &str) -> Candidate {
    Candidate {
        source: SourceName::Granola,
        id: id.into(),
        other_ids: vec![],
        title: format!("Title {id}"),
        start: DateTime::parse_from_rfc3339("2026-11-30T10:00:00-08:00").unwrap(),
        end: None,
        attendees: vec![],
        calendar_event_id: None,
        calendar_hint: None,
        calendar_link_absent: false,
        captured_by_me: Some(true),
        imported: false,
        link: Some(format!("https://notes.example.test/d/{id}")),
        updated_at: None,
    }
}

/// A handler for fetch: one meeting, optional transcript pages.
fn fetch_handler(
    summary: &'static str,
    participants: &'static str,
    transcript: impl Fn(&Value) -> Result<String, McpError> + Send + Sync + 'static,
) -> impl Fn(&str, &Value) -> Result<String, McpError> + Send + Sync + 'static {
    move |tool, args| match tool {
        "get_meetings" => Ok(get_xml(&get_meeting_el("not_M1", summary, "", participants), &[])),
        "get_meeting_transcript" => transcript(args),
        other => panic!("unexpected tool {other}"),
    }
}

#[test]
fn allowlist_is_exactly_the_three_read_tools() {
    assert_eq!(GRANOLA_ALLOW, &["search_meetings", "get_meetings", "get_meeting_transcript"]);
}

#[tokio::test]
async fn pages_search_until_no_cursor() {
    let fake = Fake::new(|tool, args| match tool {
        "search_meetings" => Ok(if args.get("cursor").is_none() { SEARCH_1.to_string() } else { SEARCH_2.to_string() }),
        "get_meetings" => Ok(get_xml("", &[])),
        other => panic!("unexpected tool {other}"),
    });
    let cands = source(&fake).list(range().0, range().1).await.unwrap();
    let searches = fake.calls_to("search_meetings");
    assert_eq!(searches.len(), 2, "{searches:?}");
    assert_eq!(searches[1]["cursor"], "cursor-2");
    for s in &searches {
        assert!(s.get("attended_only").is_none() && s.get("captured_by_me_only").is_none(), "{s}");
        assert!(s["from_date"].as_str().unwrap().contains("2026-11-25"), "{s}");
        assert!(s["to_date"].as_str().unwrap().contains("2026-12-02"), "{s}");
    }
    let ids: Vec<&str> = cands.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["not_AAA111", "not_BBB222", "not_CCC333"]);
}

#[tokio::test]
async fn evt_ids_ignored() {
    let evt_in_data = search_xml(
        &format!("{}{}", meeting_el("evt_sneaky", "", "owner@example.com"), meeting_el("not_REAL1", "", "owner@example.com")),
        None,
    );
    let page = format!(
        "{}\n<upcoming_meetings count=\"1\"><upcoming_meeting id=\"evt_up\" title=\"U\" meeting_at=\"2026-12-03T10:00:00-08:00\" /></upcoming_meetings>",
        evt_in_data
    );
    let fake = Fake::new(move |tool, _| match tool {
        "search_meetings" => Ok(page.clone()),
        "get_meetings" => Ok(get_xml("", &[])),
        other => panic!("unexpected tool {other}"),
    });
    let cands = source(&fake).list(range().0, range().1).await.unwrap();
    assert_eq!(cands.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["not_REAL1"]);
    let requested: Vec<String> = fake.calls_to("get_meetings").iter().flat_map(ids_arg).collect();
    assert_eq!(requested, ["not_REAL1"]);
}

#[tokio::test]
async fn omitted_meetings_rerequested() {
    let ids: Vec<String> = (1..=7).map(|i| format!("not_M{i}")).collect();
    let search = search_xml(&ids.iter().map(|i| meeting_el(i, "", "owner@example.com")).collect::<String>(), None);
    let fake = Fake::new(move |tool, args| match tool {
        "search_meetings" => Ok(search.clone()),
        "get_meetings" => {
            let req = ids_arg(args);
            assert!(req.len() <= 5, "too many ids: {req:?}");
            // Return the first three, omit the rest.
            let (give, omit) = req.split_at(req.len().min(3));
            let body: String = give.iter().map(|i| get_meeting_el(i, "s", "", "owner@example.com")).collect();
            let omit: Vec<&str> = omit.iter().map(String::as_str).collect();
            Ok(get_xml(&body, &omit))
        }
        other => panic!("unexpected tool {other}"),
    });
    let cands = source(&fake).list(range().0, range().1).await.unwrap();
    assert_eq!(cands.len(), 7);
    // Every candidate got its detail (the get_meetings link), so nothing stayed omitted.
    assert!(cands.iter().all(|c| c.link.as_deref().is_some_and(|l| l.contains("/d/"))), "{cands:?}");
    assert!(cands.iter().all(|c| c.end.is_some()), "omitted meetings were not re-requested");
    let mut requested: Vec<String> = fake.calls_to("get_meetings").iter().flat_map(ids_arg).collect();
    requested.sort();
    requested.dedup();
    assert_eq!(requested.len(), 7);
}

#[tokio::test]
async fn candidate_fields_and_other_ids_from_search() {
    let fake = Fake::new(|tool, args| match tool {
        "search_meetings" => Ok(SEARCH_1.replace("has_more=\"true\"", "has_more=\"false\"")),
        "get_meetings" => {
            assert_eq!(ids_arg(args), ["not_AAA111", "not_BBB222", "not_AAA222", "not_AAA333"]);
            Ok(get_xml(&get_meeting_el("not_AAA111", "s", "", "owner@example.com"), &[]))
        }
        other => panic!("unexpected tool {other}"),
    });
    let cands = source(&fake).list(range().0, range().1).await.unwrap();
    assert_eq!(cands.len(), 2);
    let a = &cands[0];
    assert_eq!(a.source, SourceName::Granola);
    assert_eq!(a.other_ids, ["not_AAA222", "not_AAA333"]);
    assert_eq!(a.title, "Sync & plan <Q4> caf\u{e9}");
    assert_eq!(a.start, DateTime::parse_from_rfc3339("2026-11-30T10:00:00-08:00").unwrap());
    assert_eq!(a.end, Some(DateTime::parse_from_rfc3339("2026-11-30T10:30:00-08:00").unwrap()));
    assert_eq!(a.link.as_deref(), Some("https://notes.example.test/d/not_AAA111"));
    assert!(a.updated_at.is_some());
    assert!(a.attendees.contains(&Attendee { name: None, email: Some("owner@example.com".into()), response: None }));
    assert!(a.attendees.contains(&Attendee { name: Some("Alice Example".into()), email: None, response: None }));
    assert!(cands[1].other_ids.is_empty());
    // The second meeting got no detail: it keeps its search data and the link template.
    assert_eq!(cands[1].link.as_deref(), Some("https://notes.example.test/d/not_BBB222?utm_source=mcp"));
}

#[tokio::test]
async fn captured_by_me_from_flag_default_override_and_note_creator() {
    // 1: default (no attribute). 2: explicit false. 3: no default at all, creator marker is the owner.
    let m = format!(
        "{}{}",
        meeting_el("not_D1", "", "owner@example.com"),
        meeting_el("not_D2", " captured_by_me=\"false\"", "owner@example.com")
    );
    let with_default = search_xml(&m, None);
    let no_default = search_xml(&meeting_el("not_D3", "", "x@example.com"), None).replace("flag_defaults=\"captured_by_me=true listed_as_participant=true is_workspace_visible=false\"", "");
    let fake = Fake::new(move |tool, args| match tool {
        "search_meetings" => Ok(if args["from_date"].as_str().unwrap().contains("2026-11-25") { with_default.clone() } else { no_default.clone() }),
        "get_meetings" => {
            let body: String = ids_arg(args)
                .iter()
                .map(|i| get_meeting_el(i, "s", "", "Owen Example (note creator) from Example Co (owner@example.com), Zed (z@example.com)"))
                .collect();
            Ok(get_xml(&body, &[]))
        }
        other => panic!("unexpected tool {other}"),
    });
    let cands = source(&fake).list(range().0, range().1).await.unwrap();
    assert_eq!(cands[0].captured_by_me, Some(true));
    assert_eq!(cands[1].captured_by_me, Some(false));
    let later = Utc.with_ymd_and_hms(2026, 11, 26, 0, 0, 0).unwrap();
    let cands = source(&fake).list(later, range().1).await.unwrap();
    assert_eq!(cands[0].captured_by_me, Some(true), "note creator is the connected user");
}

#[tokio::test]
async fn note_creator_who_is_not_the_owner_overrides_the_listing_default() {
    let search = search_xml(&meeting_el("not_E1", "", "owner@example.com"), None);
    let fake = Fake::new(move |tool, args| match tool {
        "search_meetings" => Ok(search.clone()),
        "get_meetings" => {
            let body: String = ids_arg(args)
                .iter()
                .map(|i| get_meeting_el(i, "s", "", "Bob Sample (note creator) from Example Co (bob@example.com), Owen Example (owner@example.com)"))
                .collect();
            Ok(get_xml(&body, &[]))
        }
        other => panic!("unexpected tool {other}"),
    });
    let cands = source(&fake).list(range().0, range().1).await.unwrap();
    assert_eq!(cands[0].captured_by_me, Some(false));
}

#[tokio::test]
async fn xml_entities_decoded() {
    let fake = Fake::new(|tool, _| match tool {
        "get_meetings" => Ok(GET_AAA.to_string()),
        "get_meeting_transcript" => Ok(json!({"transcript": null, "transcript_unavailable": {"reason": "no_transcript"}}).to_string()),
        other => panic!("unexpected tool {other}"),
    });
    let f = source(&fake).fetch(&candidate("not_AAA111")).await.unwrap();
    assert_eq!(
        f.notes.as_deref(),
        Some("### Decisions\n\n- Use <b>bold</b> & \"quotes\" \u{2014} done\n\n### Private notes\n\nMy private <note> & more")
    );
}

#[tokio::test]
async fn notes_are_summary_alone_when_no_private_notes_and_none_when_empty() {
    let fake = Fake::new(fetch_handler("Just a summary.", "owner@example.com", |_| {
        Ok(json!({"transcript": null, "transcript_unavailable": "no_transcript"}).to_string())
    }));
    let f = source(&fake).fetch(&candidate("not_M1")).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some("Just a summary."));
    assert!(f.transcript.is_none());

    let fake = Fake::new(fetch_handler("", "owner@example.com", |_| {
        Ok(json!({"transcript": null, "transcript_unavailable": "no_transcript"}).to_string())
    }));
    let f = source(&fake).fetch(&candidate("not_M1")).await.unwrap();
    assert_eq!(f.notes, None);
}

#[tokio::test]
async fn transcript_pages_joined_exact() {
    // Non-ASCII, including a character outside the BMP, split across pages mid-utterance.
    let full = "[00:00:01] Microphone: hello \u{2014} caf\u{e9} \u{1F600} end\n\n[00:00:09] System audio (Pat Guest): reply here\n\n";
    let total = full.chars().count();
    assert_ne!(total, full.len(), "fixture must be non-ASCII");
    assert_ne!(total, full.encode_utf16().count(), "fixture must have a non-BMP char");
    let chars: Vec<char> = full.chars().collect();
    let (a, b) = (20usize, 45usize);
    let pages: Vec<String> = vec![chars[..a].iter().collect(), chars[a..b].iter().collect(), chars[b..].iter().collect()];
    let fake = Fake::new(fetch_handler("Notes", "owner@example.com", move |args| {
        assert_eq!(args["include_timestamps"], true);
        let off = args["offset"].as_u64().unwrap_or(0) as usize;
        assert!(args.get("chunk_ids").is_none());
        Ok(match off {
            0 => transcript_page(&pages[0], total, 0, Some(a)),
            o if o == a => transcript_page(&pages[1], total, a, Some(b)),
            o if o == b => transcript_page(&pages[2], total, b, None),
            o => panic!("bad offset {o}"),
        })
    }));
    let f = source(&fake).fetch(&candidate("not_M1")).await.unwrap();
    let t = f.transcript.unwrap();
    assert_eq!(t.source, SourceName::Granola);
    assert_eq!(t.text.as_deref(), Some(full));
    assert_eq!(t.expected_chars, Some(total));
    assert_eq!(t.link.as_deref(), Some("https://notes.example.test/d/not_M1"));
    assert_eq!(fake.calls_to("get_meeting_transcript").len(), 3);
}

#[tokio::test]
async fn char_mismatch_retries_then_links() {
    let reads = Arc::new(AtomicUsize::new(0));
    let r = reads.clone();
    let fake = Fake::new(fetch_handler("Notes", "owner@example.com", move |_| {
        r.fetch_add(1, Ordering::SeqCst);
        Ok(transcript_page("short text", 99, 0, None))
    }));
    let f = source(&fake).fetch(&candidate("not_M1")).await.unwrap();
    let t = f.transcript.unwrap();
    assert_eq!(t.text, None);
    assert_eq!(t.expected_chars, Some(99));
    assert_eq!(t.link.as_deref(), Some("https://notes.example.test/d/not_M1"));
    assert_eq!(reads.load(Ordering::SeqCst), 2, "whole read retried exactly once");
    assert_eq!(f.notes.as_deref(), Some("Notes"));
}

#[tokio::test]
async fn char_mismatch_recovers_on_retry() {
    let reads = Arc::new(AtomicUsize::new(0));
    let r = reads.clone();
    let fake = Fake::new(fetch_handler("Notes", "owner@example.com", move |_| {
        let n = r.fetch_add(1, Ordering::SeqCst);
        Ok(if n == 0 { transcript_page("abc", 4, 0, None) } else { transcript_page("abcd", 4, 0, None) })
    }));
    let t = source(&fake).fetch(&candidate("not_M1")).await.unwrap().transcript.unwrap();
    assert_eq!(t.text.as_deref(), Some("abcd"));
    assert_eq!(t.expected_chars, Some(4));
}

#[tokio::test]
async fn pending_skips() {
    for reason in ["transcript_pending", "not_happened_yet"] {
        let fake = Fake::new(fetch_handler("Notes", "owner@example.com", move |_| {
            Ok(json!({"transcript": null, "transcript_unavailable": {"reason": reason}}).to_string())
        }));
        let err = source(&fake).fetch(&candidate("not_M1")).await.unwrap_err();
        assert_eq!(err, SourceError::Pending, "{reason}");
    }
    // The reason may also be a bare string.
    let fake = Fake::new(fetch_handler("Notes", "owner@example.com", |_| {
        Ok(json!({"transcript": null, "transcript_unavailable": "transcript_pending"}).to_string())
    }));
    assert_eq!(source(&fake).fetch(&candidate("not_M1")).await.unwrap_err(), SourceError::Pending);
}

const MIC: &str = "[00:00:01] Microphone: I think so\n\n[00:00:05] System audio (Pat Guest): ok\n\n";
const NO_MIC: &str = "[00:00:01] Microphone: \n\n[00:00:05] System audio (Pat Guest): ok\n\n";

async fn fetch_with(transcript: &'static str, captured: Option<bool>, participants: &'static str) -> vaire::sources::Fetched {
    let total = transcript.chars().count();
    let fake = Fake::new(fetch_handler("Notes", participants, move |_| Ok(transcript_page(transcript, total, 0, None))));
    let mut c = candidate("not_M1");
    c.captured_by_me = captured;
    source(&fake).fetch(&c).await.unwrap()
}

#[tokio::test]
async fn microphone_lines_mark_spoke_when_captured() {
    let f = fetch_with(MIC, Some(true), "owner@example.com").await;
    assert!(f.signals.contains(&Signal::GranolaCapturedByMe));
    assert!(f.signals.contains(&Signal::SpokeInTranscript));

    // Empty microphone lines are silence, not speech.
    let f = fetch_with(NO_MIC, Some(true), "owner@example.com").await;
    assert!(f.signals.contains(&Signal::GranolaCapturedByMe));
    assert!(!f.signals.contains(&Signal::SpokeInTranscript));

    // Someone else's recording: Microphone is that person, not the owner.
    let f = fetch_with(MIC, Some(false), "owner@example.com, Pat Guest").await;
    assert!(!f.signals.contains(&Signal::GranolaCapturedByMe));
    assert!(!f.signals.contains(&Signal::SpokeInTranscript));
}

#[tokio::test]
async fn shared_not_listed_only_when_owner_in_no_list() {
    // Not captured, owner nowhere: shared_not_listed.
    let f = fetch_with(MIC, Some(false), "Pat Guest (pat@example.com), Zed Person").await;
    assert!(f.signals.contains(&Signal::SharedNotListed), "{:?}", f.signals);
    // Owner listed by email (case-insensitive).
    let f = fetch_with(MIC, Some(false), "Pat Guest (pat@example.com), OWNER@Example.com").await;
    assert!(!f.signals.contains(&Signal::SharedNotListed));
    // Owner listed by whole name (case-insensitive).
    let f = fetch_with(MIC, Some(false), "owen example, Pat Guest").await;
    assert!(!f.signals.contains(&Signal::SharedNotListed));
    // A partial name is not the owner.
    let f = fetch_with(MIC, Some(false), "Owen Exampleton, Pat Guest").await;
    assert!(f.signals.contains(&Signal::SharedNotListed));
    // Owner only appears as a transcript speaker label.
    let f = fetch_with("[00:00:01] System audio (Owen Example): hi\n\n", Some(false), "Pat Guest").await;
    assert!(!f.signals.contains(&Signal::SharedNotListed));
    // Captured by the owner never gets the signal.
    let f = fetch_with(MIC, Some(true), "Pat Guest").await;
    assert!(!f.signals.contains(&Signal::SharedNotListed));
}

#[tokio::test]
async fn content_hash_covers_notes_and_transcript() {
    use sha2::{Digest, Sha256};
    let f = fetch_with(MIC, Some(true), "owner@example.com").await;
    let mut h = Sha256::new();
    h.update(b"Notes");
    h.update([0u8]);
    h.update(MIC.as_bytes());
    let want: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(f.content_hash, want);
}

#[tokio::test]
async fn rate_limit_retries_then_succeeds_or_goes_unavailable() {
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let fake = Fake::new(move |tool, _| match tool {
        "search_meetings" => {
            if c.fetch_add(1, Ordering::SeqCst) < 3 {
                Err(McpError::Tool("rate_limit: please retry in 7 seconds SECRET-TEXT".into()))
            } else {
                Ok(search_xml("", None))
            }
        }
        other => panic!("unexpected tool {other}"),
    });
    assert!(source(&fake).list(range().0, range().1).await.unwrap().is_empty());
    assert_eq!(fake.calls_to("search_meetings").len(), 4, "3 retries after the first failure");

    let fake = Fake::new(|_, _| Err(McpError::Tool("rate_limit SECRET-TEXT".into())));
    let err = source(&fake).list(range().0, range().1).await.unwrap_err();
    assert!(matches!(&err, SourceError::Unavailable(m) if !m.contains("SECRET")), "{err:?}");
    assert_eq!(fake.calls_to("search_meetings").len(), 4);
}

#[tokio::test]
async fn error_classification_is_content_free() {
    // Tool error on one meeting's fetch: Failed. Never carries server text.
    let fake = Fake::new(|_, _| Err(McpError::Tool("SECRET-TITLE exploded".into())));
    let err = source(&fake).fetch(&candidate("not_M1")).await.unwrap_err();
    assert!(matches!(&err, SourceError::Failed(m) if !m.contains("SECRET")), "{err:?}");

    // Tool error during the transcript read: also that meeting's problem.
    let fake = Fake::new(fetch_handler("Notes", "owner@example.com", |_| Err(McpError::Tool("SECRET-TITLE".into()))));
    let err = source(&fake).fetch(&candidate("not_M1")).await.unwrap_err();
    assert!(matches!(&err, SourceError::Failed(m) if !m.contains("SECRET")), "{err:?}");

    // Transport, forbidden: source-wide.
    let fake = Fake::new(|_, _| Err(McpError::Transport("connection closed")));
    let err = source(&fake).fetch(&candidate("not_M1")).await.unwrap_err();
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
    let fake = Fake::new(|_, _| Err(McpError::Forbidden));
    let err = source(&fake).fetch(&candidate("not_M1")).await.unwrap_err();
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");

    // Any failure during list, even a tool error, is source-wide.
    let fake = Fake::new(|_, _| Err(McpError::Tool("SECRET".into())));
    let err = source(&fake).list(range().0, range().1).await.unwrap_err();
    assert!(matches!(&err, SourceError::Unavailable(m) if !m.contains("SECRET")), "{err:?}");
    let search_ok = search_xml(&meeting_el("not_M1", "", "owner@example.com"), None);
    let fake = Fake::new(move |tool, _| if tool == "search_meetings" { Ok(search_ok.clone()) } else { Err(McpError::Tool("SECRET".into())) });
    let err = source(&fake).list(range().0, range().1).await.unwrap_err();
    assert!(matches!(&err, SourceError::Unavailable(m) if !m.contains("SECRET")), "{err:?}");
}

#[tokio::test]
async fn malformed_replies_never_leak_content() {
    let fake = Fake::new(|tool, _| match tool {
        "get_meetings" => Ok("<meetings_data><meeting id=\"not_M1\" title=\"SECRET-TITLE\"><summary>oops</meetings_data>".into()),
        other => panic!("unexpected tool {other}"),
    });
    let err = source(&fake).fetch(&candidate("not_M1")).await.unwrap_err();
    assert!(matches!(&err, SourceError::Failed(m) if !m.contains("SECRET")), "{err:?}");

    let fake = Fake::new(fetch_handler("Notes", "owner@example.com", |_| Ok("not json SECRET-TEXT".into())));
    let err = source(&fake).fetch(&candidate("not_M1")).await.unwrap_err();
    assert!(matches!(&err, SourceError::Failed(m) if !m.contains("SECRET")), "{err:?}");
}

#[tokio::test]
async fn hung_calls_time_out_as_unavailable() {
    let fake = Fake::with_delay(Duration::from_secs(30), |_, _| Ok(String::new()));
    let s = source(&fake).with_timeouts(Duration::from_millis(50), Duration::from_millis(50));
    let err = s.list(range().0, range().1).await.unwrap_err();
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
    let err = s.fetch(&candidate("not_M1")).await.unwrap_err();
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn concurrency_is_bounded_by_five_and_searches_by_two() {
    let fake = Fake::with_delay(Duration::from_millis(30), fetch_handler("Notes", "owner@example.com", |_| {
        Ok(transcript_page("x", 1, 0, None))
    }));
    let s = Arc::new(source(&fake));
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let s = s.clone();
        tasks.push(tokio::spawn(async move { s.fetch(&candidate("not_M1")).await.unwrap() }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert!(fake.max_inflight.load(Ordering::SeqCst) <= 5, "max {}", fake.max_inflight.load(Ordering::SeqCst));
    assert!(fake.max_inflight.load(Ordering::SeqCst) >= 2, "test must actually overlap calls");

    let fake = Fake::with_delay(Duration::from_millis(30), |_, _| Ok(search_xml("", None)));
    let s = Arc::new(source(&fake));
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let s = s.clone();
        tasks.push(tokio::spawn(async move { s.list(range().0, range().1).await.unwrap() }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(fake.max_search.load(Ordering::SeqCst), 2);
}

// ---- fix round 1 ----

fn dup_search(primary: &str, others: &str) -> String {
    format!(
        "{}<duplicate_recordings><meeting id=\"{primary}\" other_ids=\"{others}\" /></duplicate_recordings>",
        search_xml(&meeting_el(primary, "", "Bob Sample (bob@example.com)"), None)
    )
}

const BOBS: &str = "Bob Sample (note creator) from Example Co (bob@example.com), Pat Guest";
const OWENS: &str = "Owen Example (note creator) from Example Co (owner@example.com), Bob Sample (bob@example.com)";

#[tokio::test]
async fn duplicate_owned_by_the_owner_is_promoted_over_a_colleagues_primary() {
    let search = dup_search("not_BOB1", "not_OWEN1");
    let fake = Fake::new(move |tool, args| match tool {
        "search_meetings" => Ok(search.clone()),
        "get_meetings" => {
            let body: String = ids_arg(args)
                .iter()
                .map(|i| get_meeting_el(i, &format!("notes of {i}"), "", if i == "not_OWEN1" { OWENS } else { BOBS }))
                .collect();
            Ok(get_xml(&body, &[]))
        }
        "get_meeting_transcript" => Ok(transcript_page("[00:00:01] Microphone: hi\n\n", 26, 0, None)),
        other => panic!("unexpected tool {other}"),
    });
    let s = source(&fake);
    let cands = s.list(range().0, range().1).await.unwrap();
    assert_eq!(cands.len(), 1);
    let c = &cands[0];
    assert_eq!(c.id, "not_OWEN1");
    assert_eq!(c.other_ids, ["not_BOB1"]);
    assert_eq!(c.captured_by_me, Some(true));
    assert_eq!(c.link.as_deref(), Some("https://notes.example.test/d/not_OWEN1"));
    // The duplicate's metadata was requested too.
    let requested: Vec<String> = fake.calls_to("get_meetings").iter().flat_map(ids_arg).collect();
    assert!(requested.contains(&"not_OWEN1".to_string()), "{requested:?}");
    // Fetch reads the owner's note and does not call it shared.
    let f = s.fetch(c).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some("notes of not_OWEN1"));
    assert!(f.signals.contains(&Signal::GranolaCapturedByMe));
    assert!(f.signals.contains(&Signal::SpokeInTranscript));
    assert!(!f.signals.contains(&Signal::SharedNotListed), "{:?}", f.signals);
}

#[tokio::test]
async fn duplicates_owned_by_others_leave_the_primary_alone() {
    let search = dup_search("not_BOB1", "not_BOB2,not_BOB3");
    let fake = Fake::new(move |tool, args| match tool {
        "search_meetings" => Ok(search.clone()),
        "get_meetings" => {
            let body: String = ids_arg(args).iter().map(|i| get_meeting_el(i, "s", "", BOBS)).collect();
            Ok(get_xml(&body, &[]))
        }
        other => panic!("unexpected tool {other}"),
    });
    let cands = source(&fake).list(range().0, range().1).await.unwrap();
    assert_eq!(cands[0].id, "not_BOB1");
    assert_eq!(cands[0].other_ids, ["not_BOB2", "not_BOB3"]);
    assert_eq!(cands[0].captured_by_me, Some(false));
}

#[tokio::test]
async fn incomplete_search_is_unavailable() {
    for page in [
        "<pagination completion_status=\"incomplete\" has_more=\"false\" total_count=\"9\" />",
        "<pagination completion_status=\"incomplete\" has_more=\"true\" next_cursor=\"c2\" total_count=\"9\" />",
    ] {
        let page = page.to_string();
        let fake = Fake::new(move |tool, _| match tool {
            "search_meetings" => Ok(page.clone()),
            other => panic!("unexpected tool {other}"),
        });
        let err = source(&fake).list(range().0, range().1).await.unwrap_err();
        assert!(matches!(&err, SourceError::Unavailable(m) if m.contains("incomplete")), "{err:?}");
    }
}

#[tokio::test]
async fn running_out_of_pages_with_a_cursor_left_is_unavailable() {
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let fake = Fake::new(move |tool, _| match tool {
        "search_meetings" => Ok(search_xml("", Some(&format!("cursor-{}", c.fetch_add(1, Ordering::SeqCst))))),
        other => panic!("unexpected tool {other}"),
    });
    let err = source(&fake).list(range().0, range().1).await.unwrap_err();
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn notes_keep_their_own_whitespace() {
    // Only the single newline that frames the element text is formatting; everything else is content.
    let summary = "  indented line  \n\n\ttabbed\n\n";
    let private = "\n  private with spaces \n";
    let fake = Fake::new(move |tool, _| match tool {
        "get_meetings" => Ok(get_xml(&get_meeting_el("not_M1", summary, private, "owner@example.com"), &[])),
        "get_meeting_transcript" => Ok(json!({"transcript": null, "transcript_unavailable": "no_transcript"}).to_string()),
        other => panic!("unexpected tool {other}"),
    });
    let f = source(&fake).fetch(&candidate("not_M1")).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some(format!("{summary}\n\n### Private notes\n\n{private}").as_str()));

    // Whitespace-only private notes are empty, not appended.
    let fake = Fake::new(move |tool, _| match tool {
        "get_meetings" => Ok(get_xml(&get_meeting_el("not_M1", "S", "   ", "owner@example.com"), &[])),
        "get_meeting_transcript" => Ok(json!({"transcript": null, "transcript_unavailable": "no_transcript"}).to_string()),
        other => panic!("unexpected tool {other}"),
    });
    let f = source(&fake).fetch(&candidate("not_M1")).await.unwrap();
    assert_eq!(f.notes.as_deref(), Some("S"));
}

#[tokio::test]
async fn unknown_capture_emits_no_ownership_signals() {
    let mut c = candidate("not_M1");
    c.captured_by_me = None;
    let total = MIC.chars().count();
    let fake = Fake::new(fetch_handler("Notes", "Pat Guest (pat@example.com)", move |_| Ok(transcript_page(MIC, total, 0, None))));
    let f = source(&fake).fetch(&c).await.unwrap();
    assert!(f.signals.is_empty(), "{:?}", f.signals);

    // And listing leaves it undetermined when neither a flag, a creator nor a default says.
    let no_default = search_xml(&meeting_el("not_U1", "", "x@example.com"), None)
        .replace("flag_defaults=\"captured_by_me=true listed_as_participant=true is_workspace_visible=false\"", "");
    let fake = Fake::new(move |tool, args| match tool {
        "search_meetings" => Ok(no_default.clone()),
        "get_meetings" => Ok(get_xml(&ids_arg(args).iter().map(|i| get_meeting_el(i, "s", "", "Zed (z@example.com)")).collect::<String>(), &[])),
        other => panic!("unexpected tool {other}"),
    });
    assert_eq!(source(&fake).list(range().0, range().1).await.unwrap()[0].captured_by_me, None);
}
