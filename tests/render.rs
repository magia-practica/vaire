use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, FixedOffset};
use serde_norway::{Mapping, Value};
use vaire::config::{load_config, Config, ExtractionMode};
use vaire::markdown::demote::demote_headings;
use vaire::markdown::existing::{parse_existing, parse_lists, ExistingFile};
use vaire::markdown::render::{
    meeting_status, render_meeting, transcript_disposition, Disposition, Status,
};
use vaire::model::{
    ActionItem, Attendee, Deadline, Decision, Meeting, Signal, SourceName, SourceStatus, Transcript,
};
use SourceName::{ClaudeMeetings, Gemini, Granola, Yogurt};

const KEY_ORDER: [&str; 24] = [
    "title", "date", "start", "end", "duration_minutes", "timezone", "organizer",
    "attendees", "owner_invited", "owner_response", "owner_attended",
    "attendance_evidence", "meeting_link", "calendar_event_id", "unscheduled",
    "sources", "source_links", "source_status", "has_transcript", "transcript",
    "transcript_source", "tags", "status", "updated",
];

fn now() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("2026-12-02T14:00:00-08:00").unwrap()
}

fn cfg() -> Config {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(
        &p,
        "notes_repo_path = \"/tmp/notes\"\nowner_name = \"Rodion Raskolnikov\"\n\
         owner_emails = [\"rodion.raskolnikov@example.com\"]\nfinalize_after_hours = 48\n\
         timezone = \"America/Los_Angeles\"\n",
    )
    .unwrap();
    load_config(&p).unwrap()
}

fn basic_dir() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/staging/basic");
    std::fs::read_dir(root).unwrap().next().unwrap().unwrap().path()
}

fn source(s: &str) -> SourceName {
    SourceName::parse(s).unwrap_or_else(|| panic!("unknown source {s}"))
}

fn attendee(v: &serde_json::Value) -> Attendee {
    let get = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    Attendee { name: get("name"), email: get("email"), response: get("response") }
}

fn basic_fixture() -> Meeting {
    let dir = basic_dir();
    let json = |p: &str| -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join(p)).unwrap()).unwrap()
    };
    let meta = json("meta.json");
    let extracted = json("extracted.json");
    let ts = |k: &str| DateTime::parse_from_rfc3339(meta[k].as_str().unwrap()).unwrap();
    let opt = |k: &str| meta[k].as_str().map(str::to_string);
    let mut notes = BTreeMap::new();
    for e in std::fs::read_dir(dir.join("notes")).unwrap() {
        let p = e.unwrap().path();
        let name = p.file_stem().unwrap().to_str().unwrap().to_string();
        notes.insert(source(&name), std::fs::read_to_string(&p).unwrap());
    }
    let t = json("transcript.json");
    let transcript = Transcript {
        source: source(t["source"].as_str().unwrap()),
        text: Some(std::fs::read_to_string(dir.join("transcript.txt")).unwrap()),
        expected_chars: t["expected_chars"].as_u64().map(|n| n as usize),
        link: t["link"].as_str().map(str::to_string),
    };
    let links = meta["source_links"].as_object().unwrap();
    let status = meta["source_status"].as_object().unwrap();
    Meeting {
        key: "0fakeevent0basic0000000000_20261202T190000Z".into(),
        title: meta["title"].as_str().unwrap().into(),
        start: ts("start"),
        end: ts("end"),
        organizer: Some(attendee(&meta["organizer"])),
        attendees: meta["attendees"].as_array().unwrap().iter().map(attendee).collect(),
        participants: vec![],
        meeting_link: opt("meeting_link"),
        calendar_event_id: opt("calendar_event_id"),
        unscheduled: meta["unscheduled"].as_bool().unwrap(),
        owner_invited: meta["owner_invited"].as_bool().unwrap(),
        owner_response: opt("owner_response"),
        signals: serde_json::from_value(meta["attendance_signals"].clone()).unwrap(),
        source_ids: meta["source_ids"]
            .as_object()
            .unwrap()
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|v| (source(k), v.to_string())))
            .collect(),
        source_links: links.iter().map(|(k, v)| (source(k), v.as_str().map(str::to_string))).collect(),
        source_status: status
            .iter()
            .map(|(k, v)| (source(k), serde_json::from_value::<SourceStatus>(v.clone()).unwrap()))
            .collect(),
        notes,
        transcript: Some(transcript),
        action_items: serde_json::from_value::<Vec<ActionItem>>(extracted["action_items"].clone()).unwrap(),
        decisions: serde_json::from_value::<Vec<Decision>>(extracted["decisions"].clone()).unwrap(),
        deadlines: serde_json::from_value::<Vec<Deadline>>(extracted["deadlines"].clone()).unwrap(),
        keep_notes: BTreeSet::new(),
        keep_transcript: false,
    }
}

fn render(m: &Meeting, existing: Option<&ExistingFile>) -> String {
    render_meeting(m, &cfg(), now(), existing).unwrap()
}

fn front(text: &str) -> Mapping {
    assert!(text.starts_with("---\n"));
    let end = text.find("\n---\n").unwrap();
    serde_norway::from_str(&text[4..end + 1]).unwrap()
}

fn fget<'a>(fm: &'a Mapping, k: &str) -> &'a Value {
    fm.get(k).unwrap_or_else(|| panic!("missing {k}"))
}

fn fstr<'a>(fm: &'a Mapping, k: &str) -> &'a str {
    fget(fm, k).as_str().unwrap_or_else(|| panic!("{k} not a string: {:?}", fget(fm, k)))
}

fn body(text: &str) -> &str {
    text[text.find("\n---\n").unwrap() + 5..].trim_start_matches('\n')
}

fn action_lines(text: &str) -> Vec<String> {
    let b = body(text);
    let sec = b.split("## Action items\n").nth(1).unwrap().split("\n## ").next().unwrap();
    sec.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect()
}

fn with_checked(pairs: &[(&str, &str)], my_notes: &str) -> ExistingFile {
    ExistingFile {
        status: "open".into(),
        checked: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        my_notes: my_notes.into(),
        ..Default::default()
    }
}

fn strip_updated(text: &str) -> String {
    text.split_inclusive('\n').filter(|l| !l.starts_with("updated:")).collect()
}

// ---------------------------------------------------------------- golden / basics

#[test]
fn golden_basic() {
    let golden = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/basic.md")).unwrap();
    assert_eq!(render(&basic_fixture(), None), golden);
}

#[test]
fn rerender_is_stable() {
    let m = basic_fixture();
    let first = render(&m, Some(&with_checked(&[], "\nmine\n")));
    let ex = parse_existing(&first);
    let mut kept = m.clone();
    kept.notes.clear();
    kept.transcript = None;
    kept.keep_notes = [Granola, Gemini].into_iter().collect();
    kept.keep_transcript = true;
    assert_eq!(render(&kept, Some(&ex)), first);
}

#[test]
fn front_matter_keys_in_order() {
    let fm = front(&render(&basic_fixture(), None));
    let keys: Vec<&str> = fm.keys().map(|k| k.as_str().unwrap()).collect();
    assert_eq!(keys, KEY_ORDER);
}

#[test]
fn front_matter_values() {
    let fm = front(&render(&basic_fixture(), None));
    assert_eq!(fstr(&fm, "date"), "2026-12-02");
    assert_eq!(fstr(&fm, "start"), "2026-12-02T12:00:00-07:00");
    assert_eq!(fget(&fm, "duration_minutes").as_i64(), Some(30));
    assert_eq!(fget(&fm, "owner_attended").as_bool(), Some(true));
    assert_eq!(fget(&fm, "tags"), &serde_norway::to_value(vec!["meeting"]).unwrap());
    assert_eq!(fstr(&fm, "transcript"), "verbatim");
    assert_eq!(fget(&fm, "has_transcript").as_bool(), Some(true));
    assert_eq!(fstr(&fm, "transcript_source"), "granola");
    assert_eq!(fstr(&fm, "status"), "open");
    assert_eq!(fget(&fm, "sources"), &serde_norway::to_value(vec!["granola", "gemini"]).unwrap());
    assert_eq!(fstr(&fm, "updated"), now().to_rfc3339());
}

#[test]
fn date_is_in_configured_timezone() {
    let mut m = basic_fixture();
    m.start = DateTime::parse_from_rfc3339("2026-12-03T04:00:00+00:00").unwrap();
    m.end = DateTime::parse_from_rfc3339("2026-12-03T04:30:00+00:00").unwrap();
    let fm = front(&render(&m, None));
    assert_eq!(fstr(&fm, "date"), "2026-12-02");
    assert!(fstr(&fm, "start").ends_with("+00:00"));
}

#[test]
fn hostile_title_round_trips() {
    let mut m = basic_fixture();
    m.title = "Q4: \"Plan\" — A/B #1".into();
    assert_eq!(fstr(&front(&render(&m, None)), "title"), "Q4: \"Plan\" — A/B #1");
}

#[test]
fn hostile_scalars_round_trip() {
    let cases = [
        "", "yes", "No", "null", "~", "123", "1.5", "1e3", "0x1F", "0o7", "1_000", ".inf", "-.5",
        "+1", "1:30", "<<", "=", "2026-12-02", "2026-12-02T12:00:00-07:00", "a: b", "a #b", "#a",
        "- a", "a ", " a", "x:", "it's", "multi\nline", "tab\there", "a\r\nb", "\u{85}", "@a",
        "`a", "%a", "!a", "é ü — ✓", ":x", "?x", "&x", "*x", "|x", ">x", "[x", "{x", ",x", "true",
        "'q'", "\"q\"", "plain text", "a/b-c", "https://x.example/a?b=c",
    ];
    for c in cases {
        let mut m = basic_fixture();
        m.title = c.to_string();
        let out = render(&m, None);
        assert_eq!(fstr(&front(&out), "title"), c, "title {c:?}\n{out}");
    }
}

#[test]
fn owner_items_are_checkboxes_others_bullets() {
    let lines = action_lines(&render(&basic_fixture(), None));
    assert_eq!(lines.len(), 3);
    assert!(lines[0].starts_with("- [ ] Draft the beta announcement"));
    assert!(lines[0].contains("[[Rodion Raskolnikov]] 📅 2026-12-09"));
    assert!(lines[1].starts_with("- ") && !lines[1].starts_with("- ["));
    assert!(lines[1].contains("[[Bob Sample]]") && !lines[1].contains("📅"));
    assert!(lines[2].starts_with("- ") && !lines[2].starts_with("- ["));
    assert!(lines[2].contains("owner: unassigned"));
}

#[test]
fn checked_state_preserved() {
    let ex = with_checked(&[("draft the beta announcement", "✅ 2026-12-03")], "");
    let lines = action_lines(&render(&basic_fixture(), Some(&ex)));
    assert!(lines[0].starts_with("- [x] Draft the beta announcement"));
    assert!(lines[0].contains("✅ 2026-12-03"));
}

#[test]
fn checked_without_suffix() {
    let ex = with_checked(&[("draft the beta announcement", "")], "");
    assert!(action_lines(&render(&basic_fixture(), Some(&ex)))[0].starts_with("- [x] "));
}

#[test]
fn empty_sections_render_none_recorded() {
    let mut m = basic_fixture();
    m.action_items.clear();
    m.decisions.clear();
    m.deadlines.clear();
    let out = render(&m, None);
    for h in ["Action items", "Decisions", "Deadlines"] {
        assert!(out.contains(&format!("## {h}\n_None recorded._\n")), "{h}");
    }
}

#[test]
fn my_notes_empty_without_existing() {
    assert!(render(&basic_fixture(), None).ends_with("\n## My notes\n"));
}

#[test]
fn my_notes_preserved_verbatim() {
    let mine = "\nmine\r\n\n- keep  \n";
    let out = render(&basic_fixture(), Some(&with_checked(&[], mine)));
    assert!(out.ends_with(&format!("\n## My notes\n{mine}")));
}

#[test]
fn callout_first_when_not_present() {
    let mut m = basic_fixture();
    m.signals.clear();
    m.owner_response = Some("declined".into());
    let out = render(&m, None);
    assert!(body(&out).lines().next().unwrap().starts_with("> [!note] Rodion was not present (declined)"));
    assert_eq!(fget(&front(&out), "owner_attended").as_bool(), Some(false));
}

#[test]
fn callout_uses_the_configured_display_name() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(
        &p,
        "notes_repo_path = \"/tmp/notes\"\nowner_name = \"Rodion Raskolnikov\"\nowner_display_name = \"Rodya\"\n\
         owner_emails = [\"rodion.raskolnikov@example.com\"]\ntimezone = \"America/Los_Angeles\"\n",
    )
    .unwrap();
    let c = load_config(&p).unwrap();
    let mut m = basic_fixture();
    m.signals.clear();
    m.owner_response = None;
    let out = render_meeting(&m, &c, now(), None).unwrap();
    assert_eq!(body(&out).lines().next().unwrap(), "> [!note] Rodya's attendance is unknown");
}

#[test]
fn no_callout_when_attended() {
    assert!(!body(&render(&basic_fixture(), None)).starts_with('>'));
}

#[test]
fn not_present_tag() {
    let mut m = basic_fixture();
    m.signals = vec![Signal::SharedNotListed];
    m.unscheduled = true;
    let fm = front(&render(&m, None));
    assert_eq!(
        fget(&fm, "tags"),
        &serde_norway::to_value(vec!["meeting", "unscheduled", "not-present"]).unwrap()
    );
}

#[test]
fn section_order() {
    let out = render(&basic_fixture(), None);
    let heads: Vec<&str> = body(&out).lines().filter(|l| l.starts_with("## ")).collect();
    assert_eq!(
        heads,
        [
            "## Action items", "## Decisions", "## Deadlines", "## Notes — Granola",
            "## Notes — Gemini", "## Transcript (source: granola)", "## My notes",
        ]
    );
}

#[test]
fn notes_copied_exactly() {
    let mut m = basic_fixture();
    m.notes = [(Granola, "a  \r\nb\n".to_string())].into();
    let out = render(&m, None);
    assert!(out.contains(
        "## Notes — Granola\n<!-- vaire:begin notes:granola -->\na  \r\nb\n<!-- vaire:end -->\n\n## "
    ));
}

#[test]
fn verbatim_transcript_exact_with_crlf() {
    let m = basic_fixture();
    let text = m.transcript.as_ref().unwrap().text.clone().unwrap();
    assert!(text.contains("\r\n"));
    let out = render(&m, None);
    assert!(out.contains(&format!(
        "## Transcript (source: granola)\n<!-- vaire:begin transcript -->\n{text}<!-- vaire:end -->\n"
    )));
}

#[test]
fn transcript_char_mismatch_links() {
    let mut m = basic_fixture();
    let t = m.transcript.as_mut().unwrap();
    t.expected_chars = t.expected_chars.map(|n| n + 1);
    let text = t.text.clone().unwrap();
    let out = render(&m, None);
    let fm = front(&out);
    assert_eq!(fstr(&fm, "transcript"), "linked");
    assert_eq!(fget(&fm, "has_transcript").as_bool(), Some(true));
    assert!(!out.contains(&text));
    assert!(out.contains(
        "## Transcript (source: granola)\n<!-- vaire:begin transcript -->\n[Transcript in granola]\
         (https://notes.example.com/granola/gr-0001/transcript)\n<!-- vaire:end -->\n"
    ));
}

#[test]
fn transcript_verbatim_when_length_unconfirmed() {
    // Brief item 6: text with no expected_chars (Gemini) is verbatim. Python linked it.
    let mut m = basic_fixture();
    m.transcript.as_mut().unwrap().expected_chars = None;
    assert_eq!(fstr(&front(&render(&m, None)), "transcript"), "verbatim");
}

#[test]
fn gemini_transcript_is_verbatim() {
    let mut m = basic_fixture();
    *m.transcript.as_mut().unwrap() = Transcript {
        source: Gemini, text: Some("g: hi\n".into()), expected_chars: None, link: None,
    };
    let out = render(&m, None);
    assert!(out.contains("## Transcript (source: gemini)\n<!-- vaire:begin transcript -->\ng: hi\n<!-- vaire:end -->\n"));
    assert_eq!(fstr(&front(&out), "transcript_source"), "gemini");
}

#[test]
fn linked_without_link() {
    let mut m = basic_fixture();
    let t = m.transcript.as_mut().unwrap();
    t.link = None;
    t.text = None;
    let out = render(&m, None);
    assert!(out.contains(
        "## Transcript (source: granola)\n<!-- vaire:begin transcript -->\n\
         _Transcript available in granola; not copied._\n<!-- vaire:end -->\n"
    ));
}

#[test]
fn no_transcript_section_when_none() {
    let mut m = basic_fixture();
    m.transcript = None;
    let out = render(&m, None);
    let fm = front(&out);
    assert_eq!(fget(&fm, "has_transcript").as_bool(), Some(false));
    assert_eq!(fstr(&fm, "transcript"), "none");
    assert!(fget(&fm, "transcript_source").is_null());
    assert!(!out.contains("## Transcript"));
}

#[test]
fn transcript_disposition_cases() {
    let t = |text: Option<&str>, n: Option<usize>| Transcript {
        source: Granola, text: text.map(str::to_string), expected_chars: n, link: None,
    };
    assert_eq!(transcript_disposition(None), Disposition::None);
    assert_eq!(transcript_disposition(Some(&t(Some("abc"), Some(3)))), Disposition::Verbatim);
    assert_eq!(transcript_disposition(Some(&t(Some("abc"), Some(4)))), Disposition::Linked);
    assert_eq!(transcript_disposition(Some(&t(Some("é"), Some(1)))), Disposition::Verbatim);
    assert_eq!(transcript_disposition(Some(&t(None, Some(3)))), Disposition::Linked);
    assert_eq!(transcript_disposition(Some(&t(Some("abc"), None))), Disposition::Verbatim);
}

#[test]
fn status_final_after_window() {
    let status = |hours: i64| {
        let mut m = basic_fixture();
        m.end = now() - Duration::hours(hours);
        meeting_status(&m, &cfg(), now())
    };
    assert_eq!(status(49), Status::Final);
    assert_eq!(status(47), Status::Open);
    assert_eq!(status(48), Status::Final);
}

#[test]
fn render_is_deterministic() {
    let m = basic_fixture();
    assert_eq!(render(&m, None), render(&m, None));
}

#[test]
fn rerender_with_existing_roundtrips_checked() {
    let m = basic_fixture();
    let first = render(&m, Some(&with_checked(&[("draft the beta announcement", "✅ 2026-12-03")], "\nmine\n")));
    let ex = parse_existing(&first);
    assert_eq!(ex.my_notes, "\nmine\n");
    assert_eq!(
        ex.checked,
        BTreeMap::from([("draft the beta announcement".to_string(), "✅ 2026-12-03".to_string())])
    );
    assert_eq!(render(&m, Some(&ex)), first);
}

#[test]
fn needs_action_maps_to_none() {
    let mut m = basic_fixture();
    m.owner_response = Some("needsAction".into());
    assert_eq!(fstr(&front(&render(&m, None)), "owner_response"), "none");
    m.owner_response = Some("tentative".into());
    assert_eq!(fstr(&front(&render(&m, None)), "owner_response"), "tentative");
}

// ---------------------------------------------------------------- keep (Python carry)

fn restage(m: &Meeting, keep: &[SourceName], keep_transcript: bool) -> Meeting {
    let mut r = m.clone();
    r.notes.clear();
    r.transcript = None;
    r.keep_notes = keep.iter().copied().collect();
    r.keep_transcript = keep_transcript;
    r
}

#[test]
fn keep_notes_and_transcript_round_trip() {
    let mut m = basic_fixture();
    m.notes.insert(ClaudeMeetings, "cm line  \r\n### Action items\r\n\r\n".into());
    let a = render(&m, Some(&parse_existing("## My notes\nmine\n")));
    assert!(a.contains("## Notes — Granola") && a.contains("## Transcript (source: granola)"));
    let restaged = restage(&m, &[Granola, Gemini, ClaudeMeetings], true);
    let later = now() + Duration::hours(1);
    let b = render_meeting(&restaged, &cfg(), later, Some(&parse_existing(&a))).unwrap();
    assert_ne!(b, a);
    assert_eq!(strip_updated(&b), strip_updated(&a));
    assert_ne!(fstr(&front(&b), "updated"), fstr(&front(&a), "updated"));
}

#[test]
fn keep_partial_notes_keeps_fresh_ones() {
    let m = basic_fixture();
    let a = render(&m, None);
    let mut fresh = restage(&m, &[Gemini], true);
    fresh.notes = [(Granola, "NEW granola\n".to_string())].into();
    let b = render(&fresh, Some(&parse_existing(&a)));
    assert!(b.contains("NEW granola"));
    let (fa, fb) = (front(&a), front(&b));
    assert_eq!(fget(&fb, "sources"), &serde_norway::to_value(vec!["granola", "gemini"]).unwrap());
    assert_eq!(fget(&fb, "transcript"), fget(&fa, "transcript"));
    assert_eq!(fget(&fb, "has_transcript").as_bool(), Some(true));
    assert_eq!(fstr(&fb, "transcript_source"), "granola");
    assert_eq!(
        fget(fget(&fb, "source_links").as_mapping().unwrap(), "gemini"),
        fget(fget(&fa, "source_links").as_mapping().unwrap(), "gemini")
    );
}

#[test]
fn keep_front_falls_back_to_existing() {
    let m = basic_fixture();
    let a = render(&m, None);
    let mut bare = restage(&m, &[Gemini], false);
    bare.source_links.clear();
    bare.source_status.clear();
    let b = render(&bare, Some(&parse_existing(&a)));
    for field in ["source_links", "source_status"] {
        assert_eq!(
            fget(fget(&front(&b), field).as_mapping().unwrap(), "gemini"),
            fget(fget(&front(&a), field).as_mapping().unwrap(), "gemini"),
            "{field}"
        );
    }
}

#[test]
fn keep_without_existing_errors() {
    let m = basic_fixture();
    let err = |m: &Meeting, e: Option<&ExistingFile>| {
        render_meeting(m, &cfg(), now(), e).unwrap_err().to_string()
    };
    assert!(err(&restage(&m, &[Gemini], false), None).contains("gemini"));
    assert!(err(&restage(&m, &[], true), None).contains("transcript"));
    let existing = parse_existing(&render(&m, None));
    assert!(err(&restage(&m, &[ClaudeMeetings], false), Some(&existing)).contains("claude_meetings"));
    let mut no_tr = m.clone();
    no_tr.transcript = None;
    let no_tr = parse_existing(&render(&no_tr, None));
    assert!(err(&restage(&m, &[], true), Some(&no_tr)).contains("transcript"));
}

#[test]
fn keep_missing_section_errors() {
    let m = basic_fixture();
    let existing = parse_existing(&render(&m, None));
    assert!(render_meeting(&restage(&m, &[Yogurt], false), &cfg(), now(), Some(&existing)).is_err());
}

// ---------------------------------------------------------------- new behaviours

#[test]
fn notes_with_h2_survive_reparse() {
    let mut m = basic_fixture();
    m.notes.insert(Gemini, "intro\n## Action items\n- [x] fake\n".into());
    let ex = parse_existing(&render(&m, None));
    assert_eq!(ex.notes[&Gemini], "intro\n#### Action items\n- [x] fake\n");
    assert!(ex.checked.is_empty());
}

#[test]
fn demote_skips_code_fences() {
    let s = "# a\n```\n# not\n```\n## b\n~~~sh\n## nope\n~~~\n# c\n";
    assert_eq!(demote_headings(s), "### a\n```\n# not\n```\n#### b\n~~~sh\n## nope\n~~~\n### c\n");
    // a shorter or different fence does not close a block
    assert_eq!(demote_headings("````\n```\n# in\n````\n# out\n"), "````\n```\n# in\n````\n### out\n");
    assert_eq!(demote_headings("```\n~~~\n# in\n"), "```\n~~~\n# in\n");
}

#[test]
fn demote_caps_at_six() {
    assert_eq!(demote_headings("#### a\n##### b\n###### c\n"), "###### a\n###### b\n###### c\n");
}

#[test]
fn demote_leaves_other_bytes_alone() {
    let s = "#nospace\n#\n####### seven\n  # indented\r\n#\ttab\r\nplain \u{e9}\n";
    assert_eq!(demote_headings(s), "#nospace\n#\n####### seven\n  # indented\r\n###\ttab\r\nplain \u{e9}\n");
    assert_eq!(demote_headings(""), "");
}

#[test]
fn kept_section_not_demoted_twice() {
    let mut m = basic_fixture();
    m.notes.insert(Gemini, "# Top\n".into());
    let first = render(&m, None);
    let ex = parse_existing(&first);
    assert_eq!(ex.notes[&Gemini], "### Top\n");
    let again = render(&restage(&m, &[Granola, Gemini], true), Some(&ex));
    assert_eq!(again, first);
}

#[test]
fn attendee_name_filled_by_email() {
    let mut m = basic_fixture();
    m.attendees[2].name = None;
    m.organizer.as_mut().unwrap().name = None;
    m.participants = vec![
        Attendee { name: Some("Bobby Sample".into()), email: Some("BOB.SAMPLE@example.com".into()), response: None },
        Attendee { name: Some("Alicia".into()), email: Some("alice.example@example.com".into()), response: None },
    ];
    let fm = front(&render(&m, None));
    let attendees = fget(&fm, "attendees").as_sequence().unwrap();
    assert_eq!(fstr(attendees[2].as_mapping().unwrap(), "name"), "Bobby Sample");
    assert_eq!(fstr(attendees[2].as_mapping().unwrap(), "link"), "[[Bobby Sample]]");
    let org = fget(&fm, "organizer").as_mapping().unwrap();
    assert_eq!(fstr(org, "name"), "Alicia");
    // an unmatched attendee stays nameless
    m.participants.clear();
    let fm = front(&render(&m, None));
    let a = fget(&fm, "attendees").as_sequence().unwrap()[2].as_mapping().unwrap();
    assert!(fget(a, "name").is_null() && fget(a, "link").is_null());
}

#[test]
fn yogurt_section_heading() {
    let mut m = basic_fixture();
    m.notes.insert(Yogurt, "y notes\n".into());
    m.source_links.insert(Yogurt, Some("https://y.example/1".into()));
    m.source_status.insert(Yogurt, SourceStatus::Ok);
    let out = render(&m, None);
    assert!(out.contains("## Notes — Yogurt\n<!-- vaire:begin notes:yogurt -->\ny notes\n<!-- vaire:end -->\n"));
    let heads: Vec<&str> = body(&out).lines().filter(|l| l.starts_with("## Notes")).collect();
    assert_eq!(heads, ["## Notes — Granola", "## Notes — Yogurt", "## Notes — Gemini"]);
    let fm = front(&out);
    assert_eq!(
        fget(&fm, "sources"),
        &serde_norway::to_value(vec!["granola", "yogurt", "gemini"]).unwrap()
    );
    assert_eq!(fstr(fget(&fm, "source_links").as_mapping().unwrap(), "yogurt"), "https://y.example/1");
    assert_eq!(fstr(fget(&fm, "source_status").as_mapping().unwrap(), "yogurt"), "ok");
}

// ---------------------------------------------------------------- existing.py port

const FILE: &str = "---\ntitle: Sync\nstatus: final\n---\n\n# Sync\n\n## Action items\n\
- [ ] Open thing — [[Someone]] `gemini`\n\
- [x] Draft spec — [[Rodion Raskolnikov]] ✅ 2026-12-03 `granola`\n\
- [x] Plain done\n## Decisions\n- [x] not an action item\n\n## My notes\nfrom source\n## My notes\nmine line 1\n\nmine line 2\n";

#[test]
fn existing_parse() {
    let e = parse_existing(FILE);
    assert_eq!(e.status, "final");
    assert_eq!(
        e.checked,
        BTreeMap::from([
            ("draft spec".to_string(), "✅ 2026-12-03".to_string()),
            ("plain done".to_string(), String::new()),
        ])
    );
    assert_eq!(e.my_notes, "mine line 1\n\nmine line 2\n");
}

#[test]
fn existing_no_front_matter_no_notes() {
    let e = parse_existing("# x\n\n## Action items\n- [ ] a\n");
    assert_eq!(e.status, "");
    assert!(e.checked.is_empty());
    assert_eq!(e.my_notes, "");
}

#[test]
fn existing_front_matter_without_status() {
    assert_eq!(parse_existing("---\ntitle: a\n---\nbody\n").status, "");
}

#[test]
fn existing_checked_ignores_my_notes_section_and_keeps_code_spans() {
    let text = "## Action items\n- [x] Update `foo.py` ✅ 2026-12-03 `granola`\n\
- [ ] Update `bar.py` `granola`\n\n## My notes\n- [x] Update `bar.py` ✅ 2026-12-04\n";
    let e = parse_existing(text);
    assert_eq!(
        e.checked,
        BTreeMap::from([("update `foo.py`".to_string(), "✅ 2026-12-03".to_string())])
    );
    assert_eq!(e.my_notes, "- [x] Update `bar.py` ✅ 2026-12-04\n");
}

#[test]
fn existing_checked_scan_stops_after_action_items_and_never_reenters() {
    let text = "## Action items\n- [x] Real done ✅ 2026-12-03\n\
## Notes — Gemini\n### Next steps\n\
## Action items\n- [x] Rodion's item from Gemini notes\n\
## Decisions\n- [x] nope\n";
    assert_eq!(
        parse_existing(text).checked,
        BTreeMap::from([("real done".to_string(), "✅ 2026-12-03".to_string())])
    );
}

#[test]
fn existing_checked_scan_skips_marked_sections() {
    let text = "## Action items\n- [x] Real done\n\n## Notes — Gemini\n<!-- vaire:begin notes:gemini -->\n\
## Action items\n- [x] inside notes\n<!-- vaire:end -->\n\n## My notes\n";
    assert_eq!(
        parse_existing(text).checked,
        BTreeMap::from([("real done".to_string(), String::new())])
    );
}

#[test]
fn existing_sections_extracted_exactly() {
    let gran = "- granola line  \r\n";
    let gem = "intro\r\n## Action items\r\n- inner  \r\n\r\n";
    let tr = "Alice: hi  \r\nBob: yo\r\n";
    let text = format!(
        "---\ntitle: T\nstatus: open\ntranscript: verbatim\nsource_links:\n  gemini: http://g\n---\n\n\
## Action items\n- [ ] a\n\n\
## Notes — Granola\n<!-- vaire:begin notes:granola -->\n{gran}<!-- vaire:end -->\n\n\
## Notes — Gemini\n<!-- vaire:begin notes:gemini -->\n{gem}<!-- vaire:end -->\n\n\
## Transcript (source: granola)\n<!-- vaire:begin transcript -->\n{tr}<!-- vaire:end -->\n\n\
## My notes\nmine\n"
    );
    let e = parse_existing(&text);
    assert_eq!(e.notes, BTreeMap::from([(Granola, gran.to_string()), (Gemini, gem.to_string())]));
    assert_eq!(e.transcript, Some((Granola, tr.to_string())));
    assert_eq!(e.transcript_mode.as_deref(), Some("verbatim"));
    let links = e.front.get("source_links").unwrap().as_mapping().unwrap();
    assert_eq!(links.get("gemini").unwrap().as_str(), Some("http://g"));
    assert_eq!(e.my_notes, "mine\n");
}

#[test]
fn existing_no_sections() {
    let e = parse_existing("# x\n");
    assert!(e.notes.is_empty());
    assert!(e.transcript.is_none());
    assert!(e.front.is_empty());
}

#[test]
fn existing_ignores_unmarked_sections() {
    let e = parse_existing("## Notes — Granola\nold style\n\n## My notes\nm\n");
    assert!(e.notes.is_empty());
    assert_eq!(e.my_notes, "m\n");
}

// ---------------------------------------------------------------- marker safety

use vaire::markdown::render::RenderError;

#[test]
fn end_marker_in_notes_is_collision_error() {
    for body in ["a\n<!-- vaire:end -->\nb\n", "a\r\n<!-- vaire:end -->\r\nb\r\n", "<!-- vaire:end -->"] {
        let mut m = basic_fixture();
        m.notes.insert(Gemini, body.into());
        let err = render_meeting(&m, &cfg(), now(), None).unwrap_err();
        assert!(matches!(&err, RenderError::MarkerCollision { section, .. } if section == "notes:gemini"), "{err:?}");
    }
}

#[test]
fn end_marker_in_transcript_is_collision_error() {
    let mut m = basic_fixture();
    let t = m.transcript.as_mut().unwrap();
    t.text = Some("x\n<!-- vaire:end -->\ny\n".into());
    t.expected_chars = None;
    let err = render_meeting(&m, &cfg(), now(), None).unwrap_err();
    assert!(matches!(&err, RenderError::MarkerCollision { section, .. } if section == "transcript"), "{err:?}");
}

const UNCLOSED: &str = "---\ntitle: T\n---\n\n## Notes — Gemini\n<!-- vaire:begin notes:gemini -->\n\
## Action items\n- [x] phantom\n\n## My notes\nmine\n";

#[test]
fn unclosed_region_marks_malformed() {
    let e = parse_existing(UNCLOSED);
    assert!(e.malformed);
    assert!(e.notes.is_empty() && e.checked.is_empty());
    assert_eq!(e.my_notes, "mine\n");
    assert!(!parse_existing(&render(&basic_fixture(), None)).malformed);
}

#[test]
fn keep_from_malformed_existing_errors() {
    let m = basic_fixture();
    let e = parse_existing(UNCLOSED);
    let err = render_meeting(&restage(&m, &[Gemini], false), &cfg(), now(), Some(&e)).unwrap_err();
    assert!(matches!(err, RenderError::MalformedExisting { .. }), "{err:?}");
    let err = render_meeting(&restage(&m, &[], true), &cfg(), now(), Some(&e)).unwrap_err();
    assert!(matches!(err, RenderError::MalformedExisting { .. }));
    // nothing kept: a fresh render over a malformed file is still allowed
    assert!(render_meeting(&m, &cfg(), now(), Some(&e)).is_ok());
}

/// Fix round 1 (I4): lists read back from a render equal what was rendered, and render again
/// to the same text (owner, due date, checkbox and ✅ state, decisions, deadlines).
#[test]
fn lists_round_trip_through_render() {
    let d = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    let mut m = basic_fixture();
    m.action_items = vec![
        ActionItem { text: "Send the deck".into(), owner_name: Some("Rodion Raskolnikov".into()), owner_email: None, due: Some(d("2026-12-09")), sources: vec![Granola, Gemini] },
        ActionItem { text: "Draft — then review".into(), owner_name: Some("Rodion Raskolnikov".into()), owner_email: None, due: None, sources: vec![Granola] },
        ActionItem { text: "Call the vendor".into(), owner_name: None, owner_email: Some("pat@example.com".into()), due: Some(d("2026-12-10")), sources: vec![Gemini] },
        ActionItem { text: "Book a room".into(), owner_name: None, owner_email: None, due: None, sources: vec![] },
    ];
    m.decisions = vec![Decision { text: "Adopt plan B".into(), sources: vec![Granola] }];
    m.deadlines = vec![Deadline { date: d("2026-12-15"), text: "Ship v1".into(), sources: vec![Gemini, ClaudeMeetings] }];
    let first = render(&m, Some(&with_checked(&[("send the deck", "✅ 2026-12-03")], "")));
    assert!(first.contains("- [x] Send the deck — [[Rodion Raskolnikov]] 📅 2026-12-09 ✅ 2026-12-03 `granola,gemini`"), "{first}");

    let lists = parse_lists(&first);
    assert_eq!(lists.action_items, m.action_items);
    assert_eq!(lists.decisions, m.decisions);
    assert_eq!(lists.deadlines, m.deadlines);

    let mut again = m.clone();
    again.action_items = lists.action_items;
    again.decisions = lists.decisions;
    again.deadlines = lists.deadlines;
    assert_eq!(render(&again, Some(&parse_existing(&first))), first);
}

// ---------------------------------------------------------------- extraction off

fn off_cfg() -> Config {
    let mut c = cfg();
    c.extraction.mode = ExtractionMode::Off;
    c
}

fn empty_lists(mut m: Meeting) -> Meeting {
    m.action_items.clear();
    m.decisions.clear();
    m.deadlines.clear();
    m
}

#[test]
fn off_mode_new_file_has_no_extraction_sections() {
    let m = empty_lists(basic_fixture());
    let out = render_meeting(&m, &off_cfg(), now(), None).unwrap();
    for h in ["## Action items", "## Decisions", "## Deadlines"] {
        assert!(!out.contains(h), "{h} present:\n{out}");
    }
    assert!(!out.contains("_None recorded._"));
    assert!(out.contains("## Notes"), "notes still present");
    assert!(out.contains("## Transcript"), "transcript still present");
}

#[test]
fn off_mode_keeps_existing_sections_and_ticks() {
    let existing = "---\nstatus: open\n---\n## Action items\n- [x] Send the draft to Sonya — [[Rodion Raskolnikov]] ✅ 2026-12-03\n\n\
                    ## Decisions\n_None recorded._\n\n## My notes\n";
    let parsed = parse_existing(existing);
    let lists = parse_lists(existing);
    let mut m = empty_lists(basic_fixture());
    m.action_items = lists.action_items;
    m.decisions = lists.decisions;
    m.deadlines = lists.deadlines;
    let out = render_meeting(&m, &off_cfg(), now(), Some(&parsed)).unwrap();
    assert!(out.contains("- [x] Send the draft to Sonya"), "{out}");
    assert!(!out.contains("- [ ] Send the draft"), "tick not reset");
    assert!(out.contains("## Decisions"), "an existing heading stays even when empty");
    assert!(!out.contains("## Deadlines"), "a heading the file never had stays out");
}
