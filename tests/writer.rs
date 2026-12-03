use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Duration, FixedOffset, NaiveDate};
use vaire::config::{load_config, Config};
use vaire::model::{Meeting, SourceName, SourceStatus, Transcript};
use vaire::state::{
    compute_window, load_state, save_state, Backfill, BackfillBefore, IndexEntry, State, Window,
    FIRST_RUN_HOURS,
};
use vaire::writer::{disambiguate, effective_status, strip_updated, write_meeting, WriteError, WriteOutcome};
use vaire::markdown::render::Status;
use SourceName::{Gemini, Granola};

const KEY: &str = "abc_20261202T190000Z";

fn dt(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).unwrap()
}

fn now() -> DateTime<FixedOffset> {
    dt("2026-12-02T14:00:00-08:00")
}

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn cfg() -> Config {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    fs::write(
        &p,
        "notes_repo_path = \"/tmp/notes\"\nowner_name = \"Rodion Raskolnikov\"\n\
         owner_emails = [\"rodion.raskolnikov@example.com\"]\nfinalize_after_hours = 48\n\
         timezone = \"America/Los_Angeles\"\nbackfill_start = \"2026-01-01\"\n",
    )
    .unwrap();
    load_config(&p).unwrap()
}

fn entry(status: &str) -> IndexEntry {
    IndexEntry {
        path: "meetings/2026/12/x.md".into(),
        status: status.into(),
        end: dt("2026-12-01T17:00:00-08:00"),
        source_ids: BTreeMap::from([(Granola, "g1".to_string())]),
        transcript_chars: None,
        transcript_source: None,
        extraction_hash: None,
        written_mtime: None,
        complete: false,
        notes_hashes: BTreeMap::new(),
    }
}

// ---------------------------------------------------------------- state

#[test]
fn missing_file_gives_empty() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(load_state(d.path()).unwrap(), State::default());
}

#[test]
fn round_trip() {
    let d = tempfile::tempdir().unwrap();
    let s = State {
        last_successful_run: Some(now()),
        backfill_cursor: Some(day(2026, 3, 1)),
        index: BTreeMap::from([("k1".to_string(), entry("open")), ("k2".to_string(), entry("final"))]),
        source_reach: BTreeMap::from([(Granola, day(2026, 2, 1))]),
        source_last_ok: BTreeMap::from([(Gemini, dt("2026-12-02T13:00:00-08:00"))]),
    };
    save_state(d.path(), &s).unwrap();
    assert_eq!(load_state(d.path()).unwrap(), s);
    let raw: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(d.path().join(".vaire/state.json")).unwrap()).unwrap();
    assert_eq!(raw["backfill_cursor"], "2026-03-01");
    assert_eq!(raw["last_successful_run"], "2026-12-02T14:00:00-08:00");
    assert_eq!(raw["source_reach"]["granola"], "2026-02-01");
    assert_eq!(raw["index"]["k1"]["source_ids"]["granola"], "g1");
    assert!(fs::read_dir(d.path().join(".vaire")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
}

#[test]
fn save_overwrites() {
    let d = tempfile::tempdir().unwrap();
    save_state(d.path(), &State { last_successful_run: Some(now()), ..State::default() }).unwrap();
    let second = State { backfill_cursor: Some(day(2026, 1, 5)), ..State::default() };
    save_state(d.path(), &second).unwrap();
    assert_eq!(load_state(d.path()).unwrap(), second);
}

#[test]
fn corrupt_state_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir_all(d.path().join(".vaire")).unwrap();
    fs::write(d.path().join(".vaire/state.json"), "{garbage").unwrap();
    assert!(load_state(d.path()).is_err());
}

#[test]
fn first_run_window() {
    let w = compute_window(&State::default(), &cfg(), now());
    assert_eq!(w.since, now() - Duration::hours(FIRST_RUN_HOURS));
    assert_eq!(w.until, now());
}

#[test]
fn overlap_window_and_open_keys() {
    let last = dt("2026-12-02T08:00:00-08:00");
    let s = State {
        last_successful_run: Some(last),
        backfill_cursor: Some(day(2026, 1, 1)),
        index: BTreeMap::from([
            ("a".to_string(), entry("open")),
            ("b".to_string(), entry("final")),
            ("c".to_string(), entry("open")),
        ]),
        ..State::default()
    };
    let w = compute_window(&s, &cfg(), now());
    assert_eq!(w.since, last - Duration::hours(6));
    assert_eq!(w.open_keys(), vec!["a", "c"]);
    assert_eq!(w.backfill, None);
}

#[test]
fn backfill_no_cursor() {
    let w = compute_window(&State::default(), &cfg(), now());
    assert_eq!(
        w.backfill,
        Some(Backfill { before: BackfillBefore::Instant(w.since), after: day(2026, 1, 1), limit: 20 })
    );
}

#[test]
fn backfill_with_cursor() {
    let s = State { last_successful_run: Some(now()), backfill_cursor: Some(day(2026, 6, 1)), ..State::default() };
    let w = compute_window(&s, &cfg(), now());
    assert_eq!(
        w.backfill,
        Some(Backfill { before: BackfillBefore::Day(day(2026, 6, 1)), after: day(2026, 1, 1), limit: 20 })
    );
}

#[test]
fn backfill_done_at_or_before_start() {
    for c in [day(2026, 1, 1), day(2025, 12, 1)] {
        let s = State { last_successful_run: Some(now()), backfill_cursor: Some(c), ..State::default() };
        assert_eq!(compute_window(&s, &cfg(), now()).backfill, None);
    }
}

#[test]
fn window_to_json() {
    let j = compute_window(&State::default(), &cfg(), now()).to_json();
    assert_eq!(j["since"], (now() - Duration::hours(24)).to_rfc3339());
    assert_eq!(j["until"], now().to_rfc3339());
    assert_eq!(j["backfill"]["before"], j["since"]);
    assert_eq!(j["backfill"]["after"], "2026-01-01");
    assert_eq!(j["backfill"]["limit"], 20);
    let s = State { last_successful_run: Some(now()), backfill_cursor: Some(day(2026, 6, 1)), ..State::default() };
    assert_eq!(compute_window(&s, &cfg(), now()).to_json()["backfill"]["before"], "2026-06-01");
    let w = Window { since: now(), until: now(), open: vec![], backfill: None };
    assert!(w.to_json()["backfill"].is_null());
}

#[test]
fn index_entry_transcript_fields_round_trip() {
    let d = tempfile::tempdir().unwrap();
    let e = IndexEntry { transcript_chars: Some(96), transcript_source: Some(Granola), ..entry("open") };
    let s = State {
        index: BTreeMap::from([("k".to_string(), e), ("n".to_string(), entry("open"))]),
        ..State::default()
    };
    save_state(d.path(), &s).unwrap();
    let loaded = load_state(d.path()).unwrap();
    assert_eq!(loaded, s);
    assert_eq!(loaded.index["k"].transcript_chars, Some(96));
    assert_eq!(loaded.index["n"].transcript_chars, None);
}

#[test]
fn new_index_fields_round_trip() {
    let d = tempfile::tempdir().unwrap();
    let e = IndexEntry {
        extraction_hash: Some("abc123".into()),
        written_mtime: Some(1_700_000_000),
        complete: true,
        ..entry("final")
    };
    let s = State { index: BTreeMap::from([("k".to_string(), e.clone())]), ..State::default() };
    save_state(d.path(), &s).unwrap();
    assert_eq!(load_state(d.path()).unwrap().index["k"], e);
}

#[test]
fn old_state_without_transcript_fields_loads() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir_all(d.path().join(".vaire")).unwrap();
    fs::write(
        d.path().join(".vaire/state.json"),
        r#"{"index": {"k": {"path": "p.md", "status": "open",
            "end": "2026-12-01T17:00:00-08:00", "source_ids": {"granola": "g"}}}}"#,
    )
    .unwrap();
    let e = &load_state(d.path()).unwrap().index["k"];
    assert_eq!((e.transcript_chars, e.transcript_source), (None, None));
    assert_eq!((e.extraction_hash.clone(), e.written_mtime, e.complete), (None, None, false));
}

#[test]
fn window_open_entries() {
    let b = IndexEntry {
        path: "pb.md".into(),
        transcript_chars: Some(10),
        transcript_source: Some(Granola),
        ..entry("open")
    };
    let s = State {
        last_successful_run: Some(now()),
        index: BTreeMap::from([("b".to_string(), b), ("a".to_string(), entry("open")), ("c".to_string(), entry("final"))]),
        ..State::default()
    };
    let w = compute_window(&s, &cfg(), now());
    assert_eq!(w.open.iter().map(|o| o.key.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
    let j = w.to_json();
    assert_eq!(
        j["open"][1],
        serde_json::json!({
            "key": "b", "path": "pb.md", "end": "2026-12-01T17:00:00-08:00",
            "source_ids": {"granola": "g1"}, "transcript_chars": 10, "transcript_source": "granola",
        })
    );
    assert_eq!(j["open_keys"], serde_json::json!(["a", "b"]));
}

// --------------------------------------------------------------- writer

fn meeting(key: &str, start: &str, end: &str) -> Meeting {
    Meeting {
        key: key.into(),
        title: "Weekly Product Sync".into(),
        start: dt(start),
        end: dt(end),
        organizer: None,
        attendees: vec![],
        participants: vec![],
        meeting_link: None,
        calendar_event_id: Some(key.into()),
        unscheduled: false,
        owner_invited: true,
        owner_response: Some("accepted".into()),
        signals: vec![],
        source_ids: BTreeMap::from([(Granola, "gr-0001".to_string())]),
        source_links: BTreeMap::from([(Granola, Some("https://notes.example.com/granola/gr-0001".to_string()))]),
        source_status: BTreeMap::from([(Granola, SourceStatus::Ok)]),
        notes: BTreeMap::from([(Granola, "Summary text\n".to_string())]),
        transcript: Some(Transcript {
            source: Granola,
            text: Some("x".repeat(96)),
            expected_chars: Some(96),
            link: None,
        }),
        action_items: vec![],
        decisions: vec![],
        deadlines: vec![],
        keep_notes: BTreeSet::new(),
        keep_transcript: false,
    }
}

fn basic(key: &str) -> Meeting {
    meeting(key, "2026-12-02T11:00:00-08:00", "2026-12-02T11:30:00-08:00")
}

/// Push a file's mtime far from any test `now`, so it is never a live edit.
fn age(p: &Path) {
    set_mtime(p, UNIX_EPOCH + StdDuration::from_secs(1_000_000));
}

fn set_mtime(p: &Path, t: SystemTime) {
    fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
}

struct Env {
    root: tempfile::TempDir,
    cfg: Config,
    state: State,
}

impl Env {
    fn new() -> Env {
        Env { root: tempfile::tempdir().unwrap(), cfg: cfg(), state: State::default() }
    }
    fn write(&mut self, m: &Meeting, now: DateTime<FixedOffset>) -> WriteOutcome {
        write_meeting(self.root.path(), &self.cfg, &mut self.state, m, true, now).unwrap()
    }
    fn try_write(&mut self, m: &Meeting, complete: bool, now: DateTime<FixedOffset>) -> Result<WriteOutcome, WriteError> {
        write_meeting(self.root.path(), &self.cfg, &mut self.state, m, complete, now)
    }
    fn path(&self, key: &str) -> PathBuf {
        self.root.path().join(&self.state.index[key].path)
    }
    fn files(&self) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            let Ok(rd) = fs::read_dir(dir) else { return };
            for e in rd {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, root, out);
                } else {
                    // Relative paths in the notes repo use '/' on every OS, as the index does.
                    let rel = p.strip_prefix(root).unwrap();
                    out.push(rel.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>().join("/"));
                }
            }
        }
        walk(&self.root.path().join("meetings"), self.root.path(), &mut out);
        out.sort();
        out
    }
}

#[test]
fn render_writes_new_file_and_index() {
    let mut env = Env::new();
    let out = env.write(&basic(KEY), now());
    let rel = "meetings/2026/12/2026-12-02 1100 Weekly Product Sync.md";
    assert_eq!(out, WriteOutcome::Written { path: rel.into(), moved: false });
    assert_eq!(env.files(), vec![rel.to_string()]);
    let e = &env.state.index[KEY];
    assert_eq!((e.path.as_str(), e.status.as_str()), (rel, "open"));
    assert!(e.complete);
    assert_eq!(e.written_mtime, Some(fs::metadata(env.path(KEY)).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64));
}

#[test]
fn rerender_same_input_unchanged() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let f = env.path(KEY);
    age(&f);
    let before = fs::metadata(&f).unwrap().modified().unwrap();
    let out = env.write(&basic(KEY), dt("2026-12-02T15:00:00-08:00"));
    assert_eq!(out, WriteOutcome::Unchanged);
    assert_eq!(fs::metadata(&f).unwrap().modified().unwrap(), before);
}

#[test]
fn final_file_never_touched() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let f = env.path(KEY);
    let text = fs::read_to_string(&f).unwrap().replace("status: open", "status: final");
    fs::write(&f, &text).unwrap();
    age(&f);
    let entry_before = env.state.index[KEY].clone();
    let mut m = basic(KEY);
    m.notes.insert(Granola, "totally different\n".into());
    let out = env.write(&m, dt("2026-12-03T14:00:00-08:00"));
    assert_eq!(out, WriteOutcome::SkippedFinal);
    assert_eq!(fs::read_to_string(&f).unwrap(), text);
    assert_eq!(env.state.index[KEY], entry_before);
}

#[test]
fn reschedule_moves_file() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let old = env.path(KEY);
    let text = fs::read_to_string(&old).unwrap();
    fs::write(&old, format!("{}\nmy private thought\n", text.trim_end_matches('\n'))).unwrap();
    age(&old);
    let m = meeting(KEY, "2027-01-05T10:00:00-08:00", "2027-01-05T10:30:00-08:00");
    let out = env.write(&m, dt("2027-01-05T09:00:00-08:00"));
    let rel = "meetings/2027/01/2027-01-05 1000 Weekly Product Sync.md";
    assert_eq!(out, WriteOutcome::Written { path: rel.into(), moved: true });
    assert!(!old.exists());
    assert_eq!(env.files(), vec![rel.to_string()]);
    assert!(fs::read_to_string(env.path(KEY)).unwrap().contains("my private thought"));
    // empty 2026 directories are removed, the notes folder stays
    assert!(!env.root.path().join("meetings/2026").exists());
    assert!(env.root.path().join("meetings").is_dir());
    assert_eq!(env.state.index[KEY].path, rel);
}

#[test]
fn recurring_instances_separate() {
    let mut env = Env::new();
    let a = meeting("abc_20261201T190000Z", "2026-12-01T11:00:00-08:00", "2026-12-01T11:30:00-08:00");
    env.write(&a, now());
    env.write(&basic("abc_20261202T190000Z"), now());
    assert_eq!(env.files().len(), 2);
}

#[test]
fn write_is_atomic() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let f = env.path(KEY);
    age(&f);
    let before = fs::read(&f).unwrap();
    // a directory squatting on the temp name makes the temp write fail
    let mut tmp = f.file_name().unwrap().to_os_string();
    tmp.push(".tmp");
    fs::create_dir(f.with_file_name(tmp)).unwrap();
    let mut m = basic(KEY);
    m.notes.insert(Granola, "changed\n".into());
    let err = env.try_write(&m, true, dt("2026-12-02T15:00:00-08:00")).unwrap_err();
    assert!(matches!(err, WriteError::Io { .. }), "{err}");
    assert_eq!(fs::read(&f).unwrap(), before);
}

#[test]
fn no_tmp_files_left_behind() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let dir = env.path(KEY).parent().unwrap().to_path_buf();
    assert!(fs::read_dir(dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
}

#[test]
fn same_title_and_start_do_not_collide() {
    let mut env = Env::new();
    env.write(&basic("k1"), now());
    let mut k2 = basic("k2");
    k2.notes.insert(Granola, "second meeting\n".into());
    k2.source_links.clear();
    env.write(&k2, now());
    assert_eq!(env.files().len(), 2);
    let (p1, p2) = (env.path("k1"), env.path("k2"));
    assert_ne!(p1, p2);
    let n2 = p2.file_name().unwrap().to_string_lossy().into_owned();
    assert!(n2.chars().count() <= 120 && n2.contains('('));
    assert!(!p1.file_name().unwrap().to_string_lossy().contains('('));
    for (p, extra) in [(&p1, "notes one"), (&p2, "notes two")] {
        let t = fs::read_to_string(p).unwrap();
        fs::write(p, format!("{}\n{extra}\n", t.trim_end_matches('\n'))).unwrap();
        age(p);
    }
    let later = dt("2026-12-02T15:00:00-08:00");
    assert_eq!(env.write(&basic("k1"), later), WriteOutcome::Unchanged);
    assert_eq!(env.write(&k2, later), WriteOutcome::Unchanged);
    let t1 = fs::read_to_string(&p1).unwrap();
    let t2 = fs::read_to_string(&p2).unwrap();
    assert!(t1.contains("notes one") && !t1.contains("notes two") && !t1.contains("second meeting"));
    assert!(t2.contains("notes two") && !t2.contains("notes one") && t2.contains("second meeting"));
}

#[test]
fn move_onto_owned_path_is_disambiguated() {
    let mut env = Env::new();
    env.write(&basic("k1"), now());
    let k2 = meeting("k2", "2026-12-03T11:00:00-08:00", "2026-12-03T11:30:00-08:00");
    env.write(&k2, now());
    let p1 = env.path("k1");
    let before = fs::read(&p1).unwrap();
    let old2 = env.path("k2");
    age(&old2);
    // k2 is rescheduled onto k1's slot
    let mut moved = basic("k2");
    moved.source_links.clear();
    let out = env.write(&moved, now());
    assert!(matches!(out, WriteOutcome::Written { moved: true, .. }), "{out:?}");
    assert_eq!(fs::read(&p1).unwrap(), before);
    assert_ne!(env.state.index["k2"].path, env.state.index["k1"].path);
    assert!(env.path("k2").is_file());
    assert_eq!(env.files().len(), 2);
}

#[test]
fn index_path_outside_notes_folder_is_ignored() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let outside = env.root.path().join("outside.md");
    fs::write(&outside, "---\nstatus: final\n---\nprecious\n").unwrap();
    env.state.index.get_mut(KEY).unwrap().path = "meetings/../outside.md".into();
    let out = env.write(&basic(KEY), now());
    assert!(matches!(out, WriteOutcome::Written { .. } | WriteOutcome::Unchanged), "{out:?}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "---\nstatus: final\n---\nprecious\n");
    assert!(env.state.index[KEY].path.starts_with("meetings/2026/12/"));
}

#[test]
fn strip_updated_only_in_front_matter() {
    let text = "---\ntitle: x\nupdated: 'a'\n---\nupdated: body line\n";
    assert_eq!(strip_updated(text), "---\ntitle: x\n---\nupdated: body line\n");
    assert_eq!(strip_updated("updated: x\nno front matter\n"), "updated: x\nno front matter\n");
}

#[test]
fn disambiguate_suffix_and_length() {
    let p = disambiguate("meetings/2026/12/2026-12-02 1100 Sync.md", "k1");
    // sha1("k1") starts with 7e1b... only the shape is pinned here
    assert!(p.starts_with("meetings/2026/12/2026-12-02 1100 Sync (") && p.ends_with(").md"), "{p}");
    let long = format!("meetings/2026/12/{}.md", "a".repeat(117));
    let name = disambiguate(&long, "k1");
    assert!(name.rsplit('/').next().unwrap().chars().count() <= 120);
    assert_eq!(disambiguate(&long, "k1"), name);
    assert_ne!(disambiguate(&long, "k2"), name);
}

#[test]
fn index_records_transcript_chars() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let e = &env.state.index[KEY];
    assert_eq!((e.transcript_chars, e.transcript_source), (Some(96), Some(Granola)));
    age(&env.path(KEY));
    // a carried transcript keeps the previous values
    let mut m = basic(KEY);
    m.transcript = None;
    m.keep_transcript = true;
    env.write(&m, dt("2026-12-02T15:00:00-08:00"));
    let e = &env.state.index[KEY];
    assert_eq!((e.transcript_chars, e.transcript_source), (Some(96), Some(Granola)));
    // transcript gone and not carried: cleared
    age(&env.path(KEY));
    let mut m = basic(KEY);
    m.transcript = None;
    env.write(&m, dt("2026-12-02T16:00:00-08:00"));
    let e = &env.state.index[KEY];
    assert_eq!((e.transcript_chars, e.transcript_source), (None, None));
}

#[test]
fn transcript_chars_falls_back_to_text_length() {
    let mut env = Env::new();
    let mut m = basic(KEY);
    m.transcript.as_mut().unwrap().expected_chars = None;
    env.write(&m, now());
    assert_eq!(env.state.index[KEY].transcript_chars, Some(96));
}

#[test]
fn carry_without_existing_is_error() {
    let mut env = Env::new();
    let mut m = basic(KEY);
    m.notes.remove(&Granola);
    m.keep_notes.insert(Gemini);
    let err = env.try_write(&m, true, now()).unwrap_err();
    assert!(matches!(err, WriteError::Render(_)));
    assert!(err.to_string().contains("gemini"), "{err}");
    assert!(env.files().is_empty());
    assert!(env.state.index.is_empty());
}

#[test]
fn render_error_leaves_existing_file_and_state() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let f = env.path(KEY);
    age(&f);
    let before = fs::read(&f).unwrap();
    let state_before = env.state.clone();
    let mut m = basic(KEY);
    m.keep_notes.insert(Gemini); // existing file has no gemini section
    assert!(env.try_write(&m, true, dt("2026-12-02T15:00:00-08:00")).is_err());
    assert_eq!(fs::read(&f).unwrap(), before);
    assert_eq!(env.state, state_before);
}

#[test]
fn follows_renamed_file() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let old = env.path(KEY);
    let renamed = env.root.path().join("meetings/my own folder/Renamed by hand.md");
    fs::create_dir_all(renamed.parent().unwrap()).unwrap();
    let text = fs::read_to_string(&old).unwrap();
    fs::write(&renamed, format!("{}\nhand note\n", text.trim_end_matches('\n'))).unwrap();
    fs::remove_file(&old).unwrap();
    age(&renamed);
    let out = env.write(&basic(KEY), dt("2026-12-02T15:00:00-08:00"));
    assert!(matches!(out, WriteOutcome::Written { moved: true, .. }), "{out:?}");
    assert!(!renamed.exists() && !renamed.parent().unwrap().exists());
    assert_eq!(env.files(), vec![env.state.index[KEY].path.clone()]);
    assert!(fs::read_to_string(env.path(KEY)).unwrap().contains("hand note"));
}

#[test]
fn follows_renamed_file_by_source_link() {
    let mut env = Env::new();
    let mut m = basic("unsched-granola-gr-0001");
    m.calendar_event_id = None;
    m.unscheduled = true;
    env.write(&m, now());
    let old = env.path(&m.key);
    let renamed = env.root.path().join("meetings/elsewhere.md");
    fs::rename(&old, &renamed).unwrap();
    age(&renamed);
    let out = env.write(&m, dt("2026-12-02T15:00:00-08:00"));
    assert!(matches!(out, WriteOutcome::Written { moved: true, .. }), "{out:?}");
    assert!(!renamed.exists());
    assert_eq!(env.files().len(), 1);
}

#[test]
fn rename_scan_ignores_unparseable_files() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    fs::remove_file(env.path(KEY)).unwrap();
    fs::write(env.root.path().join("meetings/junk.md"), "---\n: : [\n---\nbody\n").unwrap();
    fs::write(env.root.path().join("meetings/plain.md"), "no front matter\n").unwrap();
    let out = env.write(&basic(KEY), now());
    assert!(matches!(out, WriteOutcome::Written { moved: false, .. }), "{out:?}");
}

#[test]
fn deleted_file_is_recreated() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let f = env.path(KEY);
    let rel = env.state.index[KEY].path.clone();
    fs::remove_file(&f).unwrap();
    let out = env.write(&basic(KEY), dt("2026-12-02T15:00:00-08:00"));
    assert_eq!(out, WriteOutcome::Written { path: rel, moved: false });
    assert!(f.is_file());
}

fn real_now() -> DateTime<FixedOffset> {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    DateTime::from_timestamp(secs, 0).unwrap().fixed_offset()
}

fn recent(key: &str, t: DateTime<FixedOffset>) -> Meeting {
    meeting_at(key, t - Duration::minutes(90), t - Duration::minutes(60))
}

fn meeting_at(key: &str, start: DateTime<FixedOffset>, end: DateTime<FixedOffset>) -> Meeting {
    meeting(key, &start.to_rfc3339(), &end.to_rfc3339())
}

#[test]
fn live_edit_skips() {
    let mut env = Env::new();
    let t = real_now();
    env.write(&recent(KEY, t), t);
    let f = env.path(KEY);
    let edited = format!("{}\nmid-edit\n", fs::read_to_string(&f).unwrap().trim_end_matches('\n'));
    fs::write(&f, &edited).unwrap();
    set_mtime(&f, SystemTime::now() - StdDuration::from_secs(100));
    let state_before = env.state.clone();
    let mut m = recent(KEY, t);
    m.notes.insert(Granola, "new notes\n".into());
    assert_eq!(env.write(&m, t), WriteOutcome::SkippedLiveEdit);
    assert_eq!(fs::read_to_string(&f).unwrap(), edited);
    assert_eq!(env.state, state_before);
    // once the file has been quiet for more than ten minutes, it is written again
    set_mtime(&f, SystemTime::now() - StdDuration::from_secs(1200));
    assert!(matches!(env.write(&m, t), WriteOutcome::Written { .. }));
    assert!(fs::read_to_string(&f).unwrap().contains("new notes"));
    assert!(fs::read_to_string(&f).unwrap().contains("mid-edit"));
}

#[test]
fn own_write_not_live_edit() {
    let mut env = Env::new();
    let t = real_now();
    env.write(&recent(KEY, t), t);
    let mut m = recent(KEY, t);
    m.notes.insert(Granola, "second pass\n".into());
    let out = env.write(&m, t);
    assert!(matches!(out, WriteOutcome::Written { .. }), "{out:?}");
    assert!(fs::read_to_string(env.path(KEY)).unwrap().contains("second pass"));
    let mut m = recent(KEY, t);
    m.notes.insert(Granola, "third pass\n".into());
    assert!(matches!(env.write(&m, t), WriteOutcome::Written { .. }));
}

#[test]
fn incomplete_stays_open_at_48h() {
    let mut env = Env::new();
    let m = meeting("a", "2026-11-30T09:00:00-08:00", "2026-11-30T09:30:00-08:00");
    env.try_write(&m, false, now()).unwrap();
    assert_eq!(env.state.index["a"].status, "open");
    assert!(!env.state.index["a"].complete);
    assert!(fs::read_to_string(env.path("a")).unwrap().contains("status: open"));
    age(&env.path("a"));
    env.try_write(&m, true, now()).unwrap();
    assert_eq!(env.state.index["a"].status, "final");
    assert!(fs::read_to_string(env.path("a")).unwrap().contains("status: final"));
}

#[test]
fn incomplete_finalizes_at_14d() {
    let mut env = Env::new();
    let m = meeting("a", "2026-11-17T09:00:00-08:00", "2026-11-17T09:30:00-08:00");
    env.try_write(&m, false, now()).unwrap();
    assert_eq!(env.state.index["a"].status, "final");
    assert!(fs::read_to_string(env.path("a")).unwrap().contains("status: final"));
}

#[test]
fn effective_status_boundaries() {
    let c = cfg();
    let end = dt("2026-12-01T00:00:00+00:00");
    assert_eq!(effective_status(end, &c, end + Duration::hours(47), true), Status::Open);
    assert_eq!(effective_status(end, &c, end + Duration::hours(48), true), Status::Final);
    assert_eq!(effective_status(end, &c, end + Duration::hours(48), false), Status::Open);
    assert_eq!(effective_status(end, &c, end + Duration::days(14) - Duration::seconds(1), false), Status::Open);
    assert_eq!(effective_status(end, &c, end + Duration::days(14), false), Status::Final);
}

#[test]
fn noncanonical_index_path_not_deleted() {
    for variant in ["meetings/2026/12/./%F", "meetings/2026/../2026/12/%F", "meetings//2026/12/%F", "meetings/./2026/12/%F"] {
        let mut env = Env::new();
        env.write(&basic(KEY), now());
        let canonical = env.state.index[KEY].path.clone();
        let file = canonical.rsplit('/').next().unwrap();
        env.state.index.get_mut(KEY).unwrap().path = variant.replace("%F", file);
        let f = env.root.path().join(&canonical);
        age(&f);
        let mut m = basic(KEY);
        m.notes.insert(Granola, "after\n".into());
        let out = env.write(&m, dt("2026-12-02T15:00:00-08:00"));
        assert_eq!(out, WriteOutcome::Written { path: canonical.clone(), moved: false }, "{variant}");
        assert!(f.is_file(), "{variant}");
        assert!(fs::read_to_string(&f).unwrap().contains("after"));
        assert_eq!(env.state.index[KEY].path, canonical);
    }
}

fn titled(key: &str, title: &str) -> Meeting {
    let mut m = basic(key);
    m.title = title.into();
    m
}

fn fs_is_case_insensitive(dir: &Path) -> bool {
    let a = dir.join("CaseProbe");
    fs::write(&a, "x").unwrap();
    let insensitive = dir.join("caseprobe").exists();
    fs::remove_file(a).unwrap();
    insensitive
}

#[test]
fn case_only_title_change_keeps_file() {
    let mut env = Env::new();
    if !fs_is_case_insensitive(env.root.path()) {
        eprintln!("skipped: case-sensitive filesystem");
        return;
    }
    env.write(&titled(KEY, "Weekly Sync"), now());
    let f = env.path(KEY);
    let text = fs::read_to_string(&f).unwrap();
    fs::write(&f, format!("{}\nprecious note\n", text.trim_end_matches('\n'))).unwrap();
    age(&f);
    let out = env.write(&titled(KEY, "Weekly sync"), dt("2026-12-02T15:00:00-08:00"));
    assert!(matches!(out, WriteOutcome::Written { moved: false, .. }), "{out:?}");
    let files = env.files();
    assert_eq!(files, vec!["meetings/2026/12/2026-12-02 1100 Weekly sync.md".to_string()]);
    assert_eq!(env.state.index[KEY].path, files[0]);
    assert!(fs::read_to_string(env.root.path().join(&files[0])).unwrap().contains("precious note"));
}

#[test]
fn case_variant_titles_get_distinct_files() {
    let mut env = Env::new();
    env.write(&titled("k1", "Sync"), now());
    let mut k2 = titled("k2", "sync");
    k2.source_links.clear();
    env.write(&k2, now());
    assert_eq!(env.files().len(), 2, "{:?}", env.files());
    assert_ne!(env.state.index["k1"].path, env.state.index["k2"].path);
    assert!(env.state.index["k2"].path.contains('('));
    assert!(fs::read_to_string(env.path("k1")).unwrap().contains("calendar_event_id: k1"));
    assert!(fs::read_to_string(env.path("k2")).unwrap().contains("calendar_event_id: k2"));
}

#[test]
fn foreign_file_at_canonical_path_not_adopted() {
    let mut env = Env::new();
    env.write(&basic("k1"), now());
    let f1 = env.path("k1");
    let text = fs::read_to_string(&f1).unwrap();
    fs::write(&f1, format!("{}\nA private\n", text.trim_end_matches('\n'))).unwrap();
    age(&f1);
    let before = fs::read(&f1).unwrap();
    // k1 is not indexed (e.g. its index entry was lost); k2 wants the same path
    env.state.index.clear();
    let mut k2 = basic("k2");
    k2.source_links.clear();
    let out = env.write(&k2, dt("2026-12-02T15:00:00-08:00"));
    assert!(matches!(out, WriteOutcome::Written { moved: false, .. }), "{out:?}");
    assert_eq!(fs::read(&f1).unwrap(), before);
    assert_ne!(env.path("k2"), f1);
    assert!(env.path("k2").file_name().unwrap().to_string_lossy().contains('('));
    assert!(!fs::read_to_string(env.path("k2")).unwrap().contains("A private"));
}

#[test]
fn invalid_utf8_existing_file_errors_untouched() {
    let mut env = Env::new();
    env.write(&basic(KEY), now());
    let f = env.path(KEY);
    let mut bytes = fs::read(&f).unwrap();
    bytes.extend_from_slice(b"\nhand edit \xff\xfe bytes\n");
    fs::write(&f, &bytes).unwrap();
    age(&f);
    let state_before = env.state.clone();
    let err = env.try_write(&basic(KEY), true, dt("2026-12-02T15:00:00-08:00")).unwrap_err();
    assert!(matches!(err, WriteError::Io { .. }), "{err}");
    assert_eq!(fs::read(&f).unwrap(), bytes);
    assert_eq!(env.state, state_before);
}

#[test]
fn hard_linked_old_and_new_keeps_new_content() {
    let mut env = Env::new();
    // Names differ in more than case, so this is a real hard-link pair on any filesystem.
    env.write(&titled(KEY, "Alpha Sync"), now());
    let old = env.path(KEY);
    let text = fs::read_to_string(&old).unwrap();
    let new_rel = "meetings/2026/12/2026-12-02 1100 Beta Review.md";
    let new = env.root.path().join(new_rel);
    fs::hard_link(&old, &new).unwrap();
    age(&old);
    let old_bytes = fs::read(&old).unwrap();
    let _ = text;
    let out = env.write(&titled(KEY, "Beta Review"), dt("2026-12-02T15:00:00-08:00"));
    assert_eq!(out, WriteOutcome::Written { path: new_rel.into(), moved: false });
    let got = fs::read_to_string(&new).unwrap();
    assert!(got.contains("title: Beta Review"), "{got}");
    assert_eq!(fs::read(&old).unwrap(), old_bytes, "old name untouched");
    assert_eq!(env.state.index[KEY].path, new_rel);
}
