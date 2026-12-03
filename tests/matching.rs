use std::collections::BTreeMap;

use chrono::{DateTime, FixedOffset};
use vaire::calendar::CalendarEvent;
use vaire::config::{load_config, Config};
use vaire::matching::{assemble, assemble_with_warnings, choose_transcript, Assembled};
use vaire::model::{Signal, SourceName, Transcript};
use vaire::sources::claude_meetings::ClaudeMeetingsInbox;
use vaire::sources::{Candidate, Fetched, Source};
use vaire::state::{IndexEntry, State};

use SourceName::*;

fn t(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).unwrap()
}

fn cfg() -> Config {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(
        &p,
        "notes_repo_path = \"/tmp/notes\"\nowner_name = \"Test Owner\"\n\
         owner_emails = [\"owner@example.com\"]\ntimezone = \"America/Los_Angeles\"\n",
    )
    .unwrap();
    load_config(&p).unwrap()
}

fn event(key: &str, title: &str, start: &str) -> CalendarEvent {
    let s = t(start);
    CalendarEvent {
        key: key.into(),
        title: title.into(),
        start: s,
        end: s + chrono::Duration::minutes(30),
        all_day: false,
        organizer: None,
        attendees: vec![],
        self_response: None,
        meeting_link: None,
        gemini_doc_ids: vec![],
    }
}

fn cand(source: SourceName, id: &str, title: &str, start: &str) -> Candidate {
    Candidate {
        source,
        id: id.into(),
        other_ids: vec![],
        title: title.into(),
        start: t(start),
        end: None,
        attendees: vec![],
        calendar_event_id: None,
        calendar_hint: None,
        calendar_link_absent: false,
        captured_by_me: None,
        imported: false,
        link: None,
        updated_at: None,
    }
}

fn fetched(notes: Option<&str>) -> Fetched {
    Fetched {
        notes: notes.map(str::to_string),
        transcript: None,
        signals: vec![],
        participants: vec![],
        content_hash: String::new(),
    }
}

fn found(c: Candidate) -> (Candidate, Fetched) {
    (c, fetched(Some("notes")))
}

fn entry(status: &str, end: &str, ids: &[(SourceName, &str)]) -> IndexEntry {
    IndexEntry {
        path: "p.md".into(),
        status: status.into(),
        end: t(end),
        source_ids: ids.iter().map(|(s, i)| (*s, i.to_string())).collect(),
        transcript_chars: None,
        transcript_source: None,
        extraction_hash: None,
        written_mtime: None,
        complete: false,
        notes_hashes: BTreeMap::new(),
    }
}

fn run(events: &[CalendarEvent], f: Vec<(Candidate, Fetched)>) -> Vec<Assembled> {
    assemble(events, f, &State::default(), &cfg())
}

fn by_key<'a>(v: &'a [Assembled], key: &str) -> &'a Assembled {
    v.iter().find(|a| a.key == key).unwrap_or_else(|| panic!("no meeting {key}"))
}

fn sources(a: &Assembled) -> Vec<SourceName> {
    a.parts.keys().copied().collect()
}

const T0: &str = "2026-12-02T10:00:00-08:00";

#[test]
fn event_id_match() {
    let ev = event("abc123", "Weekly sync", T0);
    let mut c = cand(ClaudeMeetings, "cm1", "Totally different", T0);
    c.calendar_event_id = Some("abc123".into());
    let r = run(&[ev], vec![found(c)]);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "abc123");
    assert!(r[0].event.is_some());
    assert_eq!(sources(&r[0]), vec![ClaudeMeetings]);
}

#[test]
fn event_id_prefix_match() {
    let ev = event("abc123_20261202T180000Z", "Weekly sync", T0);
    let mut c = cand(ClaudeMeetings, "cm1", "Unrelated words", "2026-12-02T10:05:00-08:00");
    c.calendar_event_id = Some("abc123".into());
    let r = run(&[ev], vec![found(c)]);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "abc123_20261202T180000Z");
    assert!(r[0].event.is_some());
}

#[test]
fn event_id_prefix_picks_the_instance_in_time() {
    let e1 = event("abc123_20261201T180000Z", "Weekly sync", "2026-12-01T10:00:00-08:00");
    let e2 = event("abc123_20261202T180000Z", "Weekly sync", T0);
    let mut c = cand(ClaudeMeetings, "cm1", "Weekly sync", T0);
    c.calendar_event_id = Some("abc123".into());
    let r = run(&[e1, e2], vec![found(c)]);
    assert_eq!(by_key(&r, "abc123_20261202T180000Z").parts.len(), 1);
    assert!(r.iter().all(|a| a.key != "abc123_20261201T180000Z"));
}

#[test]
fn event_id_match_with_start_off_falls_through_to_time_and_title() {
    // A base ID matches the recurring instance but the start is 11 minutes off: not attached by
    // ID. 11 minutes is outside rule 3 too, so it is unscheduled.
    let ev = event("abc123_20261202T180000Z", "Weekly sync", T0);
    let mut c = cand(ClaudeMeetings, "cm1", "Weekly sync", "2026-12-02T10:11:00-08:00");
    c.calendar_event_id = Some("abc123".into());
    let r = run(&[ev], vec![found(c)]);
    assert!(r.iter().all(|a| a.key != "abc123_20261202T180000Z"));
    assert_eq!(by_key(&r, "unsched-claude_meetings-cm1").event, None);
}

#[test]
fn event_id_match_with_start_off_attaches_by_hint_when_hint_fits() {
    // The ID match fails (15 min off with a dissimilar title), but rule 3 with the hint's
    // start and title succeeds.
    let ev = event("abc123", "Weekly sync", T0);
    let mut c = cand(Yogurt, "y1", "zzz", "2026-12-02T10:15:00-08:00");
    c.calendar_event_id = Some("abc123".into());
    c.calendar_hint = Some(("Weekly sync".into(), t(T0)));
    let r = run(&[ev], vec![found(c)]);
    assert_eq!(by_key(&r, "abc123").parts.len(), 1);
}

#[test]
fn id_confirm_is_inclusive_at_ten_minutes() {
    // The ±10 minute confirmation applies to a base-ID match against a recurring instance.
    let key = "abc123_20261202T180000Z";
    let ev = event(key, "Weekly sync", T0);
    let mut c = cand(ClaudeMeetings, "cm1", "zzz", "2026-12-02T10:10:00-08:00");
    c.calendar_event_id = Some("abc123".into());
    assert_eq!(by_key(&run(&[ev.clone()], vec![found(c)]), key).parts.len(), 1);
    let mut c = cand(ClaudeMeetings, "cm1", "zzz", "2026-12-02T10:10:01-08:00");
    c.calendar_event_id = Some("abc123".into());
    let r = run(&[ev], vec![found(c)]);
    assert!(r.iter().all(|a| a.key != key));
}

#[test]
fn full_instance_id_matches_hours_late() {
    // Claude Meetings reports the session's last-met time, which can be hours after the event.
    let key = "grd7tb8rim8c41r9lberh1tqr2_20261202T210000Z";
    let ev = event(key, "Weekly sync", "2026-12-02T21:00:00+00:00");
    let mut c = cand(ClaudeMeetings, "cm1", "Weekly sync", "2026-12-02T23:20:42+00:00");
    c.calendar_event_id = Some(key.into());
    let r = run(&[ev], vec![found(c)]);
    assert_eq!(r.len(), 1);
    assert_eq!(by_key(&r, key).parts.len(), 1);
}

#[test]
fn exact_id_hours_late_with_a_dissimilar_title_does_not_match() {
    // A project-level calendar_event_id can belong to an earlier session: a follow-up hours
    // later under another title must not take the event.
    let key = "grd7tb8rim8c41r9lberh1tqr2_20261202T210000Z";
    let ev = event(key, "Weekly sync", "2026-12-02T21:00:00+00:00");
    let mut c = cand(ClaudeMeetings, "cm1", "Hiring debrief", "2026-12-02T23:20:42+00:00");
    c.calendar_event_id = Some(key.into());
    let r = run(&[ev], vec![found(c)]);
    assert!(r.iter().all(|a| a.key != key));
    assert_eq!(by_key(&r, "unsched-claude_meetings-cm1").event, None);
}

#[test]
fn exact_id_within_ten_minutes_needs_no_title() {
    let ev = event("abc123", "Weekly sync", T0);
    let mut c = cand(ClaudeMeetings, "cm1", "zzz", "2026-12-02T10:10:00-08:00");
    c.calendar_event_id = Some("abc123".into());
    assert_eq!(by_key(&run(&[ev], vec![found(c)]), "abc123").parts.len(), 1);
}

#[test]
fn exact_id_window_runs_from_ten_minutes_before_start_to_six_hours_after_end() {
    // Event 10:00-10:30.
    let ev = event("abc123", "Weekly sync", T0);
    let at = |start: &str| {
        let mut c = cand(ClaudeMeetings, "cm1", "Weekly sync", start);
        c.calendar_event_id = Some("abc123".into());
        run(&[ev.clone()], vec![found(c)]).iter().any(|a| a.key == "abc123")
    };
    assert!(at("2026-12-02T13:00:00-08:00"));
    assert!(at("2026-12-02T16:30:00-08:00"));
    assert!(!at("2026-12-02T16:30:01-08:00"));
    assert!(at("2026-12-02T09:50:00-08:00"));
    assert!(!at("2026-12-02T09:49:59-08:00"));
}

#[test]
fn base_id_two_hours_late_does_not_match() {
    let key = "abc123_20261202T180000Z";
    let ev = event(key, "Weekly sync", T0);
    let mut c = cand(ClaudeMeetings, "cm1", "zzz", "2026-12-02T12:00:00-08:00");
    c.calendar_event_id = Some("abc123".into());
    let r = run(&[ev], vec![found(c)]);
    assert!(r.iter().all(|a| a.key != key));
    assert_eq!(by_key(&r, "unsched-claude_meetings-cm1").event, None);
}

#[test]
fn base_id_five_minutes_late_matches() {
    let key = "abc123_20261202T180000Z";
    let ev = event(key, "Weekly sync", T0);
    let mut c = cand(ClaudeMeetings, "cm1", "zzz", "2026-12-02T10:05:00-08:00");
    c.calendar_event_id = Some("abc123".into());
    assert_eq!(by_key(&run(&[ev], vec![found(c)]), key).parts.len(), 1);
}

#[test]
fn gemini_attachment_match() {
    let mut ev = event("abc123", "Weekly sync", T0);
    ev.gemini_doc_ids = vec!["doc9".into()];
    // Title and time both differ: only the attachment ties it to the event.
    let c = cand(Gemini, "doc9", "Notes about something else", "2026-12-02T13:00:00-08:00");
    let r = run(&[ev], vec![found(c)]);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "abc123");
    assert_eq!(sources(&r[0]), vec![Gemini]);
}

#[test]
fn time_title_match() {
    let ev = event("abc123", "Roadmap review Q1", T0);
    let c = cand(Granola, "g1", "Q1 roadmap review", "2026-12-02T10:04:00-08:00");
    let r = run(&[ev], vec![found(c)]);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "abc123");
}

#[test]
fn time_outside_window_or_title_too_different_does_not_match() {
    let ev = event("abc123", "Roadmap review", T0);
    let far = cand(Granola, "g1", "Roadmap review", "2026-12-02T10:11:00-08:00");
    let other = cand(Granola, "g2", "Lunch plans", T0);
    let r = run(&[ev], vec![found(far), found(other)]);
    assert!(r.iter().all(|a| a.key != "abc123"));
    assert_eq!(r.len(), 2);
    assert!(r.iter().all(|a| a.event.is_none()));
}

#[test]
fn title_threshold_is_inclusive_at_point_three() {
    // 3 shared tokens of 10 distinct: exactly 0.3.
    let ev = event("e1", "a b c d e f g", T0);
    let at = cand(Granola, "g1", "a b c h i j", T0);
    let r = run(&[ev.clone()], vec![found(at)]);
    assert_eq!(by_key(&r, "e1").parts.len(), 1);
    // 3 of 11: below.
    let below = cand(Granola, "g2", "a b c h i j k", T0);
    let r = run(&[ev], vec![found(below)]);
    assert_eq!(by_key(&r, "unsched-granola-g2").event, None);
}

#[test]
fn title_tokens_are_unicode_and_punctuation_insensitive() {
    let ev = event("e1", "Caf\u{e9} R\u{e9}union", T0);
    let c = cand(Granola, "g1", "CAF\u{c9}, r\u{e9}union!", T0);
    assert_eq!(by_key(&run(&[ev], vec![found(c)]), "e1").parts.len(), 1);
}

#[test]
fn empty_token_titles_score_zero() {
    let ev = event("e1", "---", T0);
    let c = cand(Granola, "g1", "***", T0);
    let r = run(&[ev], vec![found(c)]);
    assert_eq!(by_key(&r, "unsched-granola-g1").event, None);
}

#[test]
fn tie_becomes_unscheduled() {
    // One candidate scores the same against two events in range: attaches to neither.
    let e1 = event("e1", "Design review", T0);
    let e2 = event("e2", "Design review", "2026-12-02T10:05:00-08:00");
    let c = cand(Granola, "g1", "Design review", T0);
    let r = run(&[e1, e2], vec![found(c)]);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "unsched-granola-g1");
    assert_eq!(r[0].event, None);
}

#[test]
fn tie_breaks_when_one_event_scores_higher() {
    let e1 = event("e1", "Design review", T0);
    let e2 = event("e2", "Design", "2026-12-02T10:05:00-08:00");
    let c = cand(Granola, "g1", "Design review", T0);
    let r = run(&[e1, e2], vec![found(c)]);
    assert_eq!(by_key(&r, "e1").parts.len(), 1);
}

#[test]
fn hint_is_used_for_time_and_title() {
    // Candidate's own title and start do not fit, the linked event's do.
    let ev = event("e1", "Board prep", T0);
    let mut c = cand(Yogurt, "y1", "Recording 42", "2026-12-02T10:40:00-08:00");
    c.calendar_hint = Some(("Board prep".into(), t("2026-12-02T10:02:00-08:00")));
    assert_eq!(by_key(&run(&[ev.clone()], vec![found(c)]), "e1").parts.len(), 1);
    // The hint start is out of range: not attached, even though the candidate's own start fits.
    let mut c = cand(Yogurt, "y1", "Board prep", T0);
    c.calendar_hint = Some(("Board prep".into(), t("2026-12-02T12:00:00-08:00")));
    let r = run(&[ev], vec![found(c)]);
    assert!(r.iter().all(|a| a.key != "e1"));
}

/// A Yogurt recording whose detail said it has no calendar link.
fn unlinked(id: &str, title: &str, start: &str) -> Candidate {
    let mut c = cand(Yogurt, id, title, start);
    c.calendar_link_absent = true;
    c
}

fn event_span(key: &str, title: &str, start: &str, end: &str) -> CalendarEvent {
    let mut e = event(key, title, start);
    e.end = t(end);
    e
}

fn attached_to(r: &[Assembled]) -> Vec<String> {
    r.iter().filter(|a| a.event.is_some()).map(|a| a.key.clone()).collect()
}

#[test]
fn yogurt_recording_started_late_without_a_link_attaches_within_the_event_span() {
    // A 1:1 at 16:00-16:30 whose Yogurt recording (no calendar link) starts at 16:12.
    let ev = event("e1", "Razumikhin / Rodion 1:1", "2026-12-02T16:00:00-08:00");
    let r = run(&[ev.clone()], vec![found(unlinked("y1", "Razumikhin / Rodion 1:1", "2026-12-02T16:12:00-08:00"))]);
    assert_eq!(r.len(), 1);
    assert_eq!(sources(by_key(&r, "e1")), vec![Yogurt]);
    // The end is exclusive.
    let y = unlinked("y1", "Razumikhin / Rodion 1:1", "2026-12-02T16:29:59-08:00");
    assert_eq!(attached_to(&run(&[ev.clone()], vec![found(y)])), vec!["e1"]);
    let y = unlinked("y1", "Razumikhin / Rodion 1:1", "2026-12-02T16:30:00-08:00");
    assert!(attached_to(&run(&[ev.clone()], vec![found(y)])).is_empty());
    // A dissimilar title does not attach.
    let y = unlinked("y1", "Lunch plans", "2026-12-02T16:12:00-08:00");
    assert!(attached_to(&run(&[ev.clone()], vec![found(y)])).is_empty());
    // Other sources keep the ±10 minute window.
    let g = cand(Granola, "g1", "Razumikhin / Rodion 1:1", "2026-12-02T16:12:00-08:00");
    assert!(attached_to(&run(&[ev], vec![found(g)])).is_empty());
}

#[test]
fn yogurt_late_recording_needs_a_reported_missing_link() {
    // The detail read failed, so whether Yogurt has a link is unknown: ±10 minutes only.
    let ev = event("e1", "Razumikhin / Rodion 1:1", "2026-12-02T16:00:00-08:00");
    let y = cand(Yogurt, "y1", "Razumikhin / Rodion 1:1", "2026-12-02T16:12:00-08:00");
    assert!(attached_to(&run(&[ev], vec![found(y)])).is_empty());
}

#[test]
fn yogurt_late_recording_tie_between_overlapping_events_attaches_neither() {
    let e1 = event("e1", "Design review", "2026-12-02T16:00:00-08:00");
    let e2 = event("e2", "Design review", "2026-12-02T16:05:00-08:00");
    let r = run(&[e1, e2], vec![found(unlinked("y1", "Design review", "2026-12-02T16:20:00-08:00"))]);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "unsched-yogurt-y1");
}

#[test]
fn yogurt_ten_minute_match_beats_a_better_title_in_the_span() {
    // The recording starts 2 minutes before the second event; the first is still running and
    // has the closer title, but the ±10 minute match wins.
    let e1 = event_span("e1", "Design review", "2026-12-02T15:00:00-08:00", "2026-12-02T16:00:00-08:00");
    let e2 = event_span("e2", "Design review: API", "2026-12-02T16:00:00-08:00", "2026-12-02T16:30:00-08:00");
    let r = run(&[e1, e2], vec![found(unlinked("y1", "Design review", "2026-12-02T15:58:00-08:00"))]);
    assert_eq!(attached_to(&r), vec!["e2"]);
}

#[test]
fn yogurt_recording_at_the_second_of_back_to_back_same_title_events_takes_the_second() {
    let e1 = event_span("e1", "Razumikhin / Rodion 1:1", "2026-12-02T15:00:00-08:00", "2026-12-02T15:30:00-08:00");
    let e2 = event_span("e2", "Razumikhin / Rodion 1:1", "2026-12-02T15:30:00-08:00", "2026-12-02T16:00:00-08:00");
    let r = run(&[e1, e2], vec![found(unlinked("y1", "Razumikhin / Rodion 1:1", "2026-12-02T15:30:00-08:00"))]);
    assert_eq!(attached_to(&r), vec!["e2"]);
}

#[test]
fn yogurt_span_rule_never_matches_an_all_day_event() {
    let mut ev = event_span("e1", "Offsite", "2026-12-02T00:00:00-08:00", "2026-12-03T00:00:00-08:00");
    ev.all_day = true;
    let r = run(&[ev], vec![found(unlinked("y1", "Offsite", "2026-12-02T13:00:00-08:00"))]);
    assert!(attached_to(&r).is_empty());
}

#[test]
fn same_source_contention_higher_score_wins_loser_goes_to_leftovers() {
    let ev = event("e1", "Budget planning session", T0);
    let good = cand(Granola, "g1", "Budget planning session", T0);
    let weak = cand(Granola, "g2", "Budget notes", T0);
    let r = run(&[ev], vec![found(weak), found(good)]);
    assert_eq!(by_key(&r, "e1").parts[&Granola].0.id, "g1");
    assert_eq!(by_key(&r, "unsched-granola-g2").event, None);
}

#[test]
fn same_source_contention_smaller_delta_breaks_score_tie() {
    let ev = event("e1", "Budget planning", T0);
    let near = cand(Granola, "g1", "Budget planning", "2026-12-02T10:01:00-08:00");
    let far = cand(Granola, "g2", "Budget planning", "2026-12-02T10:08:00-08:00");
    let r = run(&[ev], vec![found(far), found(near)]);
    assert_eq!(by_key(&r, "e1").parts[&Granola].0.id, "g1");
    assert!(r.iter().any(|a| a.key == "unsched-granola-g2"));
}

#[test]
fn same_source_full_tie_attaches_neither() {
    let ev = event("e1", "Budget planning", T0);
    let a = cand(Granola, "g1", "Budget planning", "2026-12-02T10:03:00-08:00");
    let b = cand(Granola, "g2", "Budget planning", "2026-12-02T09:57:00-08:00");
    let r = run(&[ev], vec![found(a), found(b)]);
    assert!(r.iter().all(|m| m.key != "e1"));
    assert_eq!(r.len(), 2);
    assert!(r.iter().all(|m| m.event.is_none()));
}

#[test]
fn id_match_beats_title_match_in_contention() {
    let ev = event("e1", "Budget planning", T0);
    let by_title = cand(Granola, "g1", "Budget planning", T0);
    let mut by_id = cand(Granola, "g2", "Something else entirely", "2026-12-02T10:09:00-08:00");
    by_id.calendar_event_id = Some("e1".into());
    let r = run(&[ev], vec![found(by_title), found(by_id)]);
    assert_eq!(by_key(&r, "e1").parts[&Granola].0.id, "g2");
    assert!(r.iter().any(|a| a.key == "unsched-granola-g1"));
}

#[test]
fn unscheduled_group_across_sources() {
    let a = cand(Granola, "g1", "Hallway chat about launch", T0);
    let b = cand(Gemini, "d1", "Launch hallway chat", "2026-12-02T10:06:00-08:00");
    let c = cand(ClaudeMeetings, "cm1", "Unrelated standup", "2026-12-02T10:02:00-08:00");
    let r = run(&[], vec![found(b), found(a), found(c)]);
    assert_eq!(r.len(), 2);
    let m = by_key(&r, "unsched-granola-g1");
    assert_eq!(sources(m), vec![Granola, Gemini]);
    assert_eq!(by_key(&r, "unsched-claude_meetings-cm1").parts.len(), 1);
}

#[test]
fn unscheduled_key_uses_first_source_in_all_order() {
    let a = cand(Gemini, "d1", "Hallway chat", T0);
    let b = cand(Yogurt, "y1", "Hallway chat", T0);
    let r = run(&[], vec![found(a), found(b)]);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "unsched-yogurt-y1");
}

#[test]
fn unscheduled_fields_come_from_parts_in_source_order() {
    let mut g = cand(Granola, "g1", "Granola title words", "2026-12-02T10:05:00-08:00");
    g.end = Some(t("2026-12-02T10:50:00-08:00"));
    let mut d = cand(Gemini, "d1", "Granola title other", T0);
    d.end = Some(t("2026-12-02T11:30:00-08:00"));
    let r = run(&[], vec![found(d), found(g)]);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].title(), "Granola title words");
    assert_eq!(r[0].start(), t(T0));
    assert_eq!(r[0].end(), t("2026-12-02T11:30:00-08:00"));
}

#[test]
fn unscheduled_end_defaults_to_start_when_unknown() {
    let r = run(&[], vec![found(cand(Granola, "g1", "x", T0))]);
    assert_eq!(r[0].end(), t(T0));
}

#[test]
fn imported_yogurt_dropped_when_granola_present() {
    let ev = event("e1", "Customer call", T0);
    let g = cand(Granola, "g1", "Customer call", T0);
    let mut y = cand(Yogurt, "y1", "Customer call", T0);
    y.imported = true;
    let r = run(&[ev], vec![found(y), found(g)]);
    assert_eq!(sources(by_key(&r, "e1")), vec![Granola]);

    // Unscheduled grouping too.
    let g = cand(Granola, "g1", "Customer call", T0);
    let mut y = cand(Yogurt, "y1", "Customer call", T0);
    y.imported = true;
    let r = run(&[], vec![found(y), found(g)]);
    assert_eq!(r.len(), 1);
    assert_eq!(sources(&r[0]), vec![Granola]);
}

#[test]
fn imported_yogurt_kept_without_granola_and_native_yogurt_kept_with_granola() {
    let mut y = cand(Yogurt, "y1", "Customer call", T0);
    y.imported = true;
    let r = run(&[], vec![found(y)]);
    assert_eq!(sources(&r[0]), vec![Yogurt]);

    let g = cand(Granola, "g1", "Customer call", T0);
    let y = cand(Yogurt, "y1", "Customer call", T0);
    let r = run(&[], vec![found(y), found(g)]);
    assert_eq!(sources(&r[0]), vec![Granola, Yogurt]);
}

#[test]
fn index_owned_unsched_group_keeps_its_key_even_when_an_event_now_matches() {
    let mut state = State::default();
    state.index.insert(
        "unsched-gemini-d1".into(),
        entry("open", "2026-12-02T11:00:00-08:00", &[(Gemini, "d1")]),
    );
    let ev = event("e1", "Customer call", T0);
    let gm = cand(Gemini, "d1", "Customer call", T0);
    let r = assemble(&[ev], vec![found(gm)], &state, &cfg());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "unsched-gemini-d1");
    assert_eq!(r[0].event, None);
}

#[test]
fn unpinned_note_still_attaches_to_event_while_pinned_group_keeps_its_key() {
    let mut state = State::default();
    state.index.insert("unsched-gemini-d1".into(), entry("open", "2026-12-02T11:00:00-08:00", &[(Gemini, "d1")]));
    let ev = event("e1", "Customer call", T0);
    let r = assemble(
        &[ev],
        vec![found(cand(Gemini, "d1", "Customer call", T0)), found(cand(Granola, "g1", "Customer call", T0))],
        &state,
        &cfg(),
    );
    assert_eq!(by_key(&r, "e1").parts.len(), 1);
    assert_eq!(by_key(&r, "unsched-gemini-d1").parts.len(), 1);
}

#[test]
fn renamed_note_stays_on_its_indexed_event() {
    let mut state = State::default();
    state.index.insert("e1".into(), entry("open", "2026-12-02T10:30:00-08:00", &[(Granola, "g1")]));
    let ev = event("e1", "Customer call", T0);
    let g = cand(Granola, "g1", "Totally renamed", T0);
    let r = assemble(&[ev], vec![found(g)], &state, &cfg());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "e1");
    assert!(r[0].event.is_some());
    assert_eq!(r[0].parts[&Granola].0.id, "g1");
}

#[test]
fn pinned_to_event_ignores_time_too() {
    let mut state = State::default();
    state.index.insert("e1".into(), entry("open", "2026-12-02T10:30:00-08:00", &[(Granola, "g1")]));
    let ev = event("e1", "Customer call", T0);
    let g = cand(Granola, "g1", "Customer call", "2026-12-02T15:00:00-08:00");
    let r = assemble(&[ev], vec![found(g)], &state, &cfg());
    assert_eq!(r.len(), 1);
    assert!(r[0].event.is_some());
}

#[test]
fn pinned_to_event_key_not_in_range_forms_that_meeting() {
    let mut state = State::default();
    state.index.insert("old_20261101".into(), entry("open", "2026-11-01T10:30:00-08:00", &[(Granola, "g1")]));
    let r = assemble(&[], vec![found(cand(Granola, "g1", "Customer call", T0))], &state, &cfg());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "old_20261101");
    assert_eq!(r[0].event, None);
}

#[test]
fn note_owned_by_a_final_event_is_dropped_and_creates_no_new_key() {
    let mut state = State::default();
    state.index.insert("e1".into(), entry("final", "2026-12-02T10:30:00-08:00", &[(Granola, "g1")]));
    let ev = event("e1", "Customer call", T0);
    let g = cand(Granola, "g1", "Totally renamed", T0);
    let r = assemble(&[ev], vec![found(g)], &state, &cfg());
    assert!(r.is_empty());
    // Out-of-range final key: also dropped, no unsched key.
    let r = assemble(&[], vec![found(cand(Granola, "g1", "Totally renamed", T0))], &state, &cfg());
    assert!(r.is_empty());
}

#[test]
fn same_source_exact_id_tie_attaches_neither() {
    let mut ev = event("e1", "Customer call", T0);
    ev.gemini_doc_ids = vec!["dA".into(), "dB".into()];
    let a = cand(Gemini, "dA", "Customer call", T0);
    let b = cand(Gemini, "dB", "Customer call", T0);
    let r = run(&[ev], vec![found(b), found(a)]);
    assert!(r.iter().all(|m| m.key != "e1"));
    assert_eq!(r.len(), 2);
}

fn shape(r: &[Assembled]) -> Vec<(String, Option<String>, Vec<(SourceName, String)>, Vec<Signal>)> {
    r.iter()
        .map(|a| {
            (
                a.key.clone(),
                a.event.as_ref().map(|e| e.key.clone()),
                a.parts.iter().map(|(s, (c, _))| (*s, c.id.clone())).collect(),
                a.extra_signals.clone(),
            )
        })
        .collect()
}

#[test]
fn assembly_is_independent_of_input_order() {
    let mut e1 = event("e1", "Design review", T0);
    e1.gemini_doc_ids = vec!["dA".into(), "dB".into()];
    let e2 = event("e2", "Design review", "2026-12-02T10:05:00-08:00");
    let e3 = event("e3_20261202", "Budget planning", "2026-12-02T14:00:00-08:00");
    let events = vec![e1, e2, e3];
    let mut y = cand(Yogurt, "y1", "Offsite chat plan", "2026-12-02T16:00:00-08:00");
    y.imported = true;
    let mut gcap = cand(Granola, "g9", "Offsite chat plan", "2026-12-02T16:02:00-08:00");
    gcap.captured_by_me = Some(true);
    let cands = vec![
        cand(Gemini, "dA", "Design review", T0),
        cand(Gemini, "dB", "Design review", T0),
        cand(Granola, "g1", "Design review", T0),
        cand(Granola, "g2", "Budget planning", "2026-12-02T14:01:00-08:00"),
        cand(Granola, "g3", "Budget planning", "2026-12-02T14:01:00-08:00"),
        cand(ClaudeMeetings, "c1", "Budget planning", "2026-12-02T14:02:00-08:00"),
        cand(Gemini, "dC", "Lunch plans", "2026-12-02T12:00:00-08:00"),
        cand(Gemini, "dD", "Lunch plans", "2026-12-02T12:00:00-08:00"),
        cand(Yogurt, "y2", "Lunch plans", "2026-12-02T12:01:00-08:00"),
        y,
        gcap,
    ];
    let mut state = State::default();
    state.index.insert("e2".into(), entry("open", "2026-12-02T10:35:00-08:00", &[(Gemini, "dB")]));
    let baseline = shape(&assemble(&events, cands.iter().cloned().map(found).collect(), &state, &cfg()));
    assert!(!baseline.is_empty());

    let n = cands.len();
    let mut orders: Vec<Vec<usize>> = vec![(0..n).rev().collect()];
    for k in 1..n {
        orders.push((0..n).map(|i| (i + k) % n).collect());
    }
    let ev_orders = vec![vec![0, 1, 2], vec![2, 1, 0], vec![1, 2, 0]];
    for (oi, o) in orders.iter().enumerate() {
        let f: Vec<_> = o.iter().map(|&i| found(cands[i].clone())).collect();
        let ev: Vec<_> = ev_orders[oi % 3].iter().map(|&i| events[i].clone()).collect();
        assert_eq!(shape(&assemble(&ev, f, &state, &cfg())), baseline, "order {o:?}");
    }
}
#[test]
fn existing_key_reused_via_other_ids() {
    let mut state = State::default();
    state.index.insert("old".into(), entry("open", "2026-12-02T11:00:00-08:00", &[(Granola, "dup")]));
    let mut g = cand(Granola, "g1", "x", T0);
    g.other_ids = vec!["dup".into()];
    let r = assemble(&[], vec![found(g)], &state, &cfg());
    assert_eq!(r[0].key, "old");
}

#[test]
fn conflicting_existing_keys_pick_earliest_end_and_warn() {
    let mut state = State::default();
    state.index.insert("late".into(), entry("open", "2026-12-02T12:00:00-08:00", &[(Granola, "dup")]));
    state.index.insert("early".into(), entry("open", "2026-12-02T11:00:00-08:00", &[(Granola, "g1")]));
    let mut g = cand(Granola, "g1", "Same meeting", T0);
    g.other_ids = vec!["dup".into()];
    let (r, warnings) = assemble_with_warnings(&[], vec![found(g)], &state, &cfg());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "early");
    assert_eq!(warnings.len(), 1);
    assert!(!warnings[0].contains("same meeting"));
    // No conflict, no warning.
    let (_, w) = assemble_with_warnings(&[], vec![found(cand(Granola, "g1", "x", T0))], &state, &cfg());
    assert!(w.is_empty());
}

#[test]
fn final_key_dropped() {
    let mut state = State::default();
    state.index.insert("e1".into(), entry("final", "2026-12-01T11:00:00-08:00", &[(Granola, "g1")]));
    let ev = event("e1", "Customer call", T0);
    let r = assemble(&[ev], vec![found(cand(Granola, "g1", "Customer call", T0))], &state, &cfg());
    assert!(r.is_empty());
    // Final by reused key, unscheduled.
    state.index.insert("unsched-granola-g9".into(), entry("final", "2026-12-01T11:00:00-08:00", &[(Granola, "g9")]));
    let r = assemble(&[], vec![found(cand(Granola, "g9", "x", T0))], &state, &cfg());
    assert!(r.is_empty());
}

#[test]
fn meeting_without_notes_is_dropped_unless_its_key_is_open_in_the_index() {
    let ev = event("e1", "Customer call", T0);
    let no_notes = (cand(Granola, "g1", "Customer call", T0), fetched(None));
    assert!(assemble(&[ev.clone()], vec![no_notes.clone()], &State::default(), &cfg()).is_empty());
    // Events with no candidates at all are dropped too.
    assert!(assemble(&[ev.clone()], vec![], &State::default(), &cfg()).is_empty());

    let mut state = State::default();
    state.index.insert("e1".into(), entry("open", "2026-12-02T11:00:00-08:00", &[]));
    let r = assemble(&[ev.clone()], vec![no_notes.clone()], &state, &cfg());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].key, "e1");
    // Open key with no candidates at all still kept.
    let r = assemble(&[ev], vec![], &state, &cfg());
    assert_eq!(r.len(), 1);
    assert!(r[0].parts.is_empty());
}

#[test]
fn notes_from_one_part_keep_the_meeting() {
    let ev = event("e1", "Customer call", T0);
    let a = (cand(Granola, "g1", "Customer call", T0), fetched(None));
    let b = (cand(Gemini, "d1", "Customer call", T0), fetched(Some("n")));
    let r = assemble(&[ev], vec![a, b], &State::default(), &cfg());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].parts.len(), 2);
}

#[test]
fn granola_capture_flag_without_signal_is_reported_as_extra_signal() {
    let mut g = cand(Granola, "g1", "x", T0);
    g.captured_by_me = Some(true);
    let r = run(&[], vec![found(g)]);
    assert_eq!(r[0].extra_signals, vec![Signal::GranolaCapturedByMe]);
    let mut g = cand(Granola, "g1", "x", T0);
    g.captured_by_me = Some(true);
    let mut f = fetched(Some("n"));
    f.signals = vec![Signal::GranolaCapturedByMe];
    let r = run(&[], vec![(g, f)]);
    assert!(r[0].extra_signals.is_empty());
}

fn transcript(source: SourceName, text: Option<&str>) -> Transcript {
    Transcript { source, text: text.map(str::to_string), expected_chars: None, link: None }
}

#[test]
fn transcript_priority() {
    let mut parts = BTreeMap::new();
    for (s, txt) in [(Gemini, "gem"), (ClaudeMeetings, "cm"), (Yogurt, "yog")] {
        let mut f = fetched(Some("n"));
        f.transcript = Some(transcript(s, Some(txt)));
        parts.insert(s, (cand(s, "i", "x", T0), f));
    }
    assert_eq!(choose_transcript(&parts).unwrap().source, Yogurt);
    // Granola's linked transcript (text None after a mismatch) still wins.
    let mut f = fetched(Some("n"));
    f.transcript = Some(transcript(Granola, None));
    parts.insert(Granola, (cand(Granola, "g", "x", T0), f));
    let t = choose_transcript(&parts).unwrap();
    assert_eq!((t.source, t.text), (Granola, None));
    // Parts without transcripts are skipped; none at all is None.
    parts.remove(&Granola);
    parts.remove(&Yogurt);
    parts.remove(&Gemini);
    assert_eq!(choose_transcript(&parts).unwrap().source, ClaudeMeetings);
    parts.clear();
    assert!(choose_transcript(&parts).is_none());
}

#[tokio::test]
async fn inbox_failed_state_no_notes() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("inbox/claude-meetings");
    std::fs::create_dir_all(&dir).unwrap();
    let body = |state: &str, summary: &str| {
        format!(
            r#"{{"project_uuid":"p","notes_doc_uuid":"u1","calendar_event_id":null,"title":"Sync","start":"2026-12-02T10:00:00-08:00","end":null,"state":"{state}","attended":true,"summary":"{summary}","decisions":[],"action_items":[],"meeting_url":null,"attendees":[],"updated_at":null,"exported_at":"2026-12-02T12:00:00-08:00"}}"#
        )
    };
    let inbox = ClaudeMeetingsInbox::new(d.path());
    let from = t("2026-12-01T00:00:00Z").to_utc();
    let to = t("2026-12-03T00:00:00Z").to_utc();
    std::fs::write(dir.join("u1.json"), body("failed", "has text")).unwrap();
    let c = inbox.list(from, to).await.unwrap().remove(0);
    assert_eq!(inbox.fetch(&c).await.unwrap().notes, None);
    std::fs::write(dir.join("u1.json"), body("done", "")).unwrap();
    let c = inbox.list(from, to).await.unwrap().remove(0);
    assert_eq!(inbox.fetch(&c).await.unwrap().notes, None);
    std::fs::write(dir.join("u1.json"), body("done", "text")).unwrap();
    let c = inbox.list(from, to).await.unwrap().remove(0);
    assert_eq!(inbox.fetch(&c).await.unwrap().notes.as_deref(), Some("text"));
}
