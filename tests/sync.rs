//! Sync pipeline tests: fake sources, calendar and extractor; a temp notes repo with a
//! local bare remote. Synthetic data only, no network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};

use async_trait::async_trait;
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, Utc};
use vaire::calendar::{CalendarEvent, CalendarProvider};
use vaire::config::{load_config, Config, ExtractionMode};
use vaire::extract::{ExtractError, Extraction, Extractor};
use vaire::model::{ActionItem, Attendee, Decision, Signal, SourceName, SourceStatus, Transcript};
use vaire::sources::{Candidate, Fetched, Source, SourceError};
use vaire::state::{load_state, save_state, IndexEntry};
use vaire::sync::{deps_from_config, run, Deps, RunReport};

use SourceName::*;

// ------------------------------------------------------------------ fixtures

const OWNER: &str = "owner@example.com";

fn t(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).unwrap()
}

fn now() -> DateTime<FixedOffset> {
    t("2026-12-02T14:00:00-08:00")
}

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

type Log = Arc<Mutex<Vec<String>>>;

#[derive(Clone)]
enum Fetch {
    Ok(Fetched),
    Unavailable,
    Failed,
    Pending,
}

#[derive(Clone)]
struct Item {
    cand: Candidate,
    fetch: Fetch,
}

struct FakeSource {
    name: SourceName,
    items: Vec<Item>,
    list_unavailable: bool,
    log: Log,
}

#[async_trait]
impl Source for FakeSource {
    fn name(&self) -> SourceName {
        self.name
    }

    async fn list(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Candidate>, SourceError> {
        self.log.lock().unwrap().push(format!("list:{}", self.name.as_str()));
        if self.list_unavailable {
            return Err(SourceError::Unavailable("fake down".into()));
        }
        Ok(self
            .items
            .iter()
            .filter(|i| i.cand.start.with_timezone(&Utc) >= from && i.cand.start.with_timezone(&Utc) <= to)
            .map(|i| i.cand.clone())
            .collect())
    }

    async fn fetch(&self, c: &Candidate) -> Result<Fetched, SourceError> {
        self.log.lock().unwrap().push(format!("fetch:{}", c.id));
        match &self.items.iter().find(|i| i.cand.id == c.id).expect("listed").fetch {
            Fetch::Ok(f) => Ok(f.clone()),
            Fetch::Unavailable => Err(SourceError::Unavailable("fake down".into())),
            Fetch::Failed => Err(SourceError::Failed("fake fetch failed".into())),
            Fetch::Pending => Err(SourceError::Pending),
        }
    }

    fn add_calendar_docs(&self, ids: &[String]) {
        self.log.lock().unwrap().push(format!("docs:{}:{}", self.name.as_str(), ids.join(",")));
    }
}

type Hook = Arc<dyn Fn() + Send + Sync>;

struct FakeCalendar {
    events: Vec<CalendarEvent>,
    calls: Arc<Mutex<Vec<(DateTime<Utc>, DateTime<Utc>)>>>,
    log: Log,
    hook: Option<Hook>,
}

#[async_trait]
impl CalendarProvider for FakeCalendar {
    async fn events(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<CalendarEvent>, SourceError> {
        self.log.lock().unwrap().push("calendar".into());
        self.calls.lock().unwrap().push((from, to));
        if let Some(h) = &self.hook {
            h();
        }
        Ok(self.events.iter().filter(|e| e.start.with_timezone(&Utc) < to && e.end.with_timezone(&Utc) > from).cloned().collect())
    }
}

#[derive(Clone)]
struct FakeExtractor {
    calls: Arc<AtomicUsize>,
    fail: bool,
}

impl Extractor for FakeExtractor {
    fn extract(&self, notes: &BTreeMap<SourceName, String>, cfg: &Config) -> Result<Extraction, ExtractError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(ExtractError::Invalid);
        }
        let sources: Vec<SourceName> = notes.keys().copied().collect();
        Ok(Extraction {
            action_items: vec![
                ActionItem {
                    text: "Send the synthetic report".into(),
                    owner_name: Some(cfg.owner_name.clone()),
                    owner_email: Some(cfg.owner_emails[0].clone()),
                    due: Some(day(2026, 12, 9)),
                    sources: sources.clone(),
                },
                ActionItem {
                    text: "Review the fixture plan".into(),
                    owner_name: Some("Pat Example".into()),
                    owner_email: None,
                    due: None,
                    sources: sources.clone(),
                },
                ActionItem { text: "Book a room".into(), owner_name: None, owner_email: None, due: None, sources: sources.clone() },
            ],
            decisions: vec![Decision { text: "Adopt plan B".into(), sources: sources.clone() }],
            deadlines: vec![vaire::model::Deadline { date: day(2026, 12, 15), text: "Ship v1".into(), sources }],
        })
    }
}

fn event(key: &str, title: &str, start: &str) -> CalendarEvent {
    let s = t(start);
    CalendarEvent {
        key: key.into(),
        title: title.into(),
        start: s,
        end: s + Duration::minutes(30),
        all_day: false,
        organizer: Some(Attendee { name: Some("Pat Example".into()), email: Some("pat@example.com".into()), response: None }),
        attendees: vec![
            Attendee { name: Some("Test Owner".into()), email: Some(OWNER.into()), response: Some("accepted".into()) },
            Attendee { name: Some("Pat Example".into()), email: Some("pat@example.com".into()), response: Some("accepted".into()) },
        ],
        self_response: Some("accepted".into()),
        meeting_link: None,
        gemini_doc_ids: vec![],
    }
}

fn cand(source: SourceName, id: &str, title: &str, start: &str) -> Candidate {
    let s = t(start);
    Candidate {
        source,
        id: id.into(),
        other_ids: vec![],
        title: title.into(),
        start: s,
        end: Some(s + Duration::minutes(30)),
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

fn fetched(notes: Option<&str>) -> Fetched {
    Fetched {
        notes: notes.map(str::to_string),
        transcript: None,
        signals: vec![],
        participants: vec![],
        content_hash: notes.unwrap_or("").into(),
    }
}

fn verbatim(text: &str, expected: usize) -> Transcript {
    Transcript { source: Granola, text: Some(text.into()), expected_chars: Some(expected), link: Some("https://notes.example.test/t".into()) }
}

fn ok(c: Candidate, notes: &str) -> Item {
    Item { cand: c, fetch: Fetch::Ok(fetched(Some(notes))) }
}

// ------------------------------------------------------------------ repo harness

static GIT_ENV: Once = Once::new();

/// Identity and a hermetic config for git, in the test process only.
fn git_env() {
    GIT_ENV.call_once(|| {
        let empty = std::env::temp_dir().join("vaire-sync-test-empty-gitconfig");
        std::fs::write(&empty, "").unwrap();
        for (k, v) in [
            ("GIT_AUTHOR_NAME", "Test Author"),
            ("GIT_AUTHOR_EMAIL", "author@example.com"),
            ("GIT_COMMITTER_NAME", "Test Author"),
            ("GIT_COMMITTER_EMAIL", "author@example.com"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
        ] {
            std::env::set_var(k, v);
        }
        std::env::set_var("GIT_CONFIG_GLOBAL", &empty);
    });
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

struct H {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    remote: PathBuf,
    state_dir: PathBuf,
    cfg: Config,
}

fn harness(backfill_start: &str, batch: u32, overlap: u32) -> H {
    git_env();
    let tmp = tempfile::tempdir().unwrap();
    // macOS: /var -> /private/var. Elsewhere canonicalize() could add a `\\?\` prefix (Windows) that git mishandles.
    let base = if cfg!(target_os = "macos") { tmp.path().canonicalize().unwrap() } else { tmp.path().to_path_buf() };
    let remote = base.join("remote.git");
    git(&base, &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    git(&base, &["clone", "-q", remote.to_str().unwrap(), "notes"]);
    let root = base.join("notes");
    git(&root, &["checkout", "-q", "-B", "main"]);
    std::fs::write(root.join("README.md"), "notes\n").unwrap();
    git(&root, &["add", "README.md"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    git(&root, &["push", "-q", "-u", "origin", "main"]);
    finish_harness(tmp, base, root, remote, backfill_start, batch, overlap)
}

fn finish_harness(
    tmp: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    remote: PathBuf,
    backfill_start: &str,
    batch: u32,
    overlap: u32,
) -> H {
    let cfg_path = base.join("config.toml");
    std::fs::write(
        &cfg_path,
        format!(
            "notes_repo_path = {:?}\nnotes_folder = \"meetings\"\nowner_name = \"Test Owner\"\n\
             owner_emails = [\"{OWNER}\"]\ntimezone = \"America/Los_Angeles\"\nbackfill_start = \"{backfill_start}\"\n\
             backfill_batch_size = {batch}\nfinalize_after_hours = 48\noverlap_hours = {overlap}\n",
            root.to_str().unwrap()
        ),
    )
    .unwrap();
    let cfg = load_config(&cfg_path).unwrap();
    let state_dir = base.join("state");
    H { _tmp: tmp, base, root, remote, state_dir, cfg }
}

fn temp_base() -> (tempfile::TempDir, PathBuf) {
    git_env();
    let tmp = tempfile::tempdir().unwrap();
    let base = if cfg!(target_os = "macos") {
        tmp.path().canonicalize().unwrap()
    } else {
        tmp.path().to_path_buf()
    };
    (tmp, base)
}

/// The notes root is a plain folder: no git anywhere.
fn plain_harness() -> H {
    let (tmp, base) = temp_base();
    let root = base.join("notes");
    std::fs::create_dir(&root).unwrap();
    finish_harness(
        tmp,
        base.clone(),
        root,
        base.join("remote.git"),
        "2026-11-01",
        20,
        6,
    )
}

/// The notes root is `outer/notes`, inside an unrelated repo with one commit.
fn nested_harness() -> H {
    let (tmp, base) = temp_base();
    let outer = base.join("outer");
    std::fs::create_dir(&outer).unwrap();
    git(&outer, &["init", "-q", "-b", "main"]);
    git(&outer, &["config", "user.name", "Rodion"]);
    git(&outer, &["config", "user.email", "rodion@example.com"]);
    std::fs::write(outer.join("README.md"), "dotfiles\n").unwrap();
    git(&outer, &["add", "README.md"]);
    git(&outer, &["commit", "-q", "-m", "init"]);
    let root = outer.join("notes");
    std::fs::create_dir(&root).unwrap();
    finish_harness(
        tmp,
        base.clone(),
        root,
        base.join("remote.git"),
        "2026-11-01",
        20,
        6,
    )
}

/// The notes root is a repository with no remote.
fn local_repo_harness() -> H {
    let (tmp, base) = temp_base();
    let root = base.join("notes");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Rodion"]);
    git(&root, &["config", "user.email", "rodion@example.com"]);
    std::fs::write(root.join("README.md"), "notes\n").unwrap();
    git(&root, &["add", "README.md"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    finish_harness(
        tmp,
        base.clone(),
        root,
        base.join("remote.git"),
        "2026-11-01",
        20,
        6,
    )
}

struct Run {
    not_installed: Vec<SourceName>,
    sources: Vec<FakeSource>,
    events: Vec<CalendarEvent>,
    extractor: FakeExtractor,
    mode: ExtractionMode,
    blocked: Option<String>,
    hook: Option<Hook>,
    log: Log,
    calendar_calls: Arc<Mutex<Vec<(DateTime<Utc>, DateTime<Utc>)>>>,
}

impl Run {
    fn new(events: Vec<CalendarEvent>) -> Run {
        Run {
            not_installed: vec![],
            sources: vec![],
            events,
            extractor: FakeExtractor { calls: Arc::new(AtomicUsize::new(0)), fail: false },
            mode: ExtractionMode::Claude,
            blocked: None,
            hook: None,
            log: Log::default(),
            calendar_calls: Arc::default(),
        }
    }

    fn source(mut self, name: SourceName, items: Vec<Item>) -> Run {
        self.sources.push(FakeSource { name, items, list_unavailable: false, log: self.log.clone() });
        self
    }

    fn down(mut self, name: SourceName) -> Run {
        self.sources.push(FakeSource { name, items: vec![], list_unavailable: true, log: self.log.clone() });
        self
    }

    fn deps(self, h: &H) -> Deps {
        Deps {
            sources: self.sources.into_iter().map(|s| Box::new(s) as Box<dyn Source>).collect(),
            calendar: Box::new(FakeCalendar { events: self.events, calls: self.calendar_calls, log: self.log, hook: self.hook }),
            extractor: Arc::new(self.extractor),
            git: true,
            state_dir: h.state_dir.clone(),
            not_installed: self.not_installed,
            extraction: self.mode,
            extraction_blocked: self.blocked,
            warnings: vec![],
        }
    }
}

async fn sync(h: &H, r: Run, at: DateTime<FixedOffset>, batches: u32) -> RunReport {
    run(&h.cfg, r.deps(h), at, batches).await.unwrap()
}

fn md_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(md_files(&p));
            } else if p.extension().is_some_and(|x| x == "md") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn only_file(h: &H) -> String {
    let files = md_files(&h.root.join("meetings"));
    assert_eq!(files.len(), 1, "{files:?}");
    std::fs::read_to_string(&files[0]).unwrap()
}

// ------------------------------------------------------------------ brief tests

#[tokio::test]
async fn end_to_end_writes_and_commits_owned_paths_only() {
    let h = harness("2026-11-01", 20, 6);
    std::fs::create_dir_all(h.root.join("other")).unwrap();
    std::fs::write(h.root.join("other/notes.md"), "rodion's own\n").unwrap();
    std::fs::create_dir_all(h.root.join("inbox/claude-meetings")).unwrap();
    std::fs::write(h.root.join("inbox/claude-meetings/keep.txt"), "inbox\n").unwrap();

    let mut f = fetched(Some("SECRET-NOTES alpha"));
    f.transcript = Some(verbatim("[10:00] A: hi\n", 14));
    let r = Run::new(vec![event("evt1_20261202T180000Z", "Synthetic Sync", "2026-12-02T10:00:00-08:00")])
        .source(Granola, vec![Item { cand: cand(Granola, "g1", "Synthetic Sync", "2026-12-02T10:01:00-08:00"), fetch: Fetch::Ok(f) }]);
    let rep = sync(&h, r, now(), 0).await;

    assert_eq!(rep.written, 1, "{rep:?}");
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert!(!rep.degraded);
    assert_eq!(rep.per_source.get(&Granola), Some(&SourceStatus::Ok));
    assert!(rep.pushed);
    let hash = rep.commit.clone().expect("committed");

    let text = only_file(&h);
    assert!(text.contains("SECRET-NOTES alpha"));
    assert!(text.contains("calendar_event_id: evt1_20261202T180000Z"));
    assert!(text.contains("- [ ] Send the synthetic report — [[Test Owner]] 📅 2026-12-09 `granola`"));
    assert!(text.contains("[10:00] A: hi"));

    // Owned paths are committed and pushed; the owner's other file is not.
    let status = git(&h.root, &["status", "--porcelain"]);
    assert_eq!(status.trim(), "?? other/", "{status}");
    let committed = git(&h.root, &["show", "--name-only", "--format=%s", "HEAD"]);
    assert!(committed.starts_with("vaire: 1 written, 0 moved (2026-12-02T14:00:00-08:00)"), "{committed}");
    assert!(committed.contains(".vaire/state.json"));
    assert!(committed.contains("inbox/claude-meetings/keep.txt"));
    assert!(!committed.contains("other/notes.md"));
    assert_eq!(git(&h.remote, &["rev-parse", "main"]).trim(), hash);

    let st = load_state(&h.root).unwrap();
    assert_eq!(st.last_successful_run, Some(now()));
    assert!(st.index["evt1_20261202T180000Z"].extraction_hash.is_some());

    // The report is content-free.
    let json = serde_json::to_string(&rep).unwrap();
    assert!(!json.contains("SECRET-NOTES") && !json.contains("Synthetic"), "{json}");
}

fn two_source_run(granola_notes: &str) -> Run {
    let mut g = fetched(Some(granola_notes));
    g.transcript = Some(verbatim("[10:00] A: first\n", 17));
    Run::new(vec![event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00")])
        .source(Granola, vec![Item { cand: cand(Granola, "g1", "Weekly", "2026-12-02T10:00:00-08:00"), fetch: Fetch::Ok(g) }])
        .source(Gemini, vec![ok(cand(Gemini, "doc1", "Weekly", "2026-12-02T10:00:00-08:00"), "gemini notes one")])
}

#[tokio::test]
async fn degraded_keeps_section_and_does_not_advance() {
    let h = harness("2026-11-01", 20, 6);
    sync(&h, two_source_run("granola notes one"), now(), 0).await;

    let later = now() + Duration::hours(1);
    let r = Run::new(vec![event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00")])
        .down(Granola)
        .source(Gemini, vec![ok(cand(Gemini, "doc1", "Weekly", "2026-12-02T10:00:00-08:00"), "gemini notes two")]);
    let rep = sync(&h, r, later, 0).await;

    assert!(rep.degraded);
    assert_eq!(rep.per_source.get(&Granola), Some(&SourceStatus::Unavailable));
    assert_eq!(rep.per_source.get(&Gemini), Some(&SourceStatus::Ok));
    let text = only_file(&h);
    assert!(text.contains("granola notes one"), "granola section kept");
    assert!(text.contains("[10:00] A: first"), "transcript kept");
    assert!(text.contains("transcript: verbatim"));
    assert!(text.contains("gemini notes two"));
    assert!(text.contains("https://notes.example.test/d/g1"), "kept source link");
    let st = load_state(&h.root).unwrap();
    assert_eq!(st.last_successful_run, Some(now()), "not advanced");
    let e = &st.index["evt1_20261202T180000Z"];
    assert_eq!(e.source_ids.get(&Granola).map(String::as_str), Some("g1"), "kept source id stays in the index");
    assert!(!e.complete);
    assert_eq!(e.status, "open");
}

#[tokio::test]
async fn unchanged_notes_skip_extraction() {
    let h = harness("2026-11-01", 20, 6);
    let r1 = two_source_run("granola notes one");
    let calls = r1.extractor.calls.clone();
    sync(&h, r1, now(), 0).await;
    let first = only_file(&h);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let mut r2 = two_source_run("granola notes one");
    r2.extractor.calls = calls.clone();
    let rep = sync(&h, r2, now() + Duration::hours(1), 0).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no second extraction");
    assert_eq!(rep.unchanged, 1, "{rep:?}");
    assert_eq!(only_file(&h), first, "lists reused from the file unchanged");
}

#[tokio::test]
async fn extraction_failure_keeps_previous_lists() {
    let h = harness("2026-11-01", 20, 6);
    sync(&h, two_source_run("granola notes one"), now(), 0).await;
    let hash1 = load_state(&h.root).unwrap().index["evt1_20261202T180000Z"].extraction_hash.clone();

    let mut r2 = two_source_run("granola notes CHANGED");
    r2.extractor.fail = true;
    let rep = sync(&h, r2, now() + Duration::hours(1), 0).await;
    assert_eq!(rep.errors.len(), 1, "{:?}", rep.errors);
    assert!(rep.errors[0].contains("evt1_20261202T180000Z"));
    assert!(!rep.degraded);
    let text = only_file(&h);
    assert!(text.contains("granola notes CHANGED"));
    assert!(text.contains("Send the synthetic report"), "previous lists kept");
    assert!(text.contains("- Adopt plan B `granola,gemini`"));
    assert!(text.contains("- 2026-12-15 — Ship v1 `granola,gemini`"));
    let e = load_state(&h.root).unwrap().index["evt1_20261202T180000Z"].clone();
    assert!(!e.complete);
    assert_eq!(e.extraction_hash, hash1, "hash not advanced, so the next run retries");
}

#[tokio::test]
async fn stale_lock_file_does_not_block() {
    let h = harness("2026-11-01", 20, 6);
    std::fs::create_dir_all(&h.state_dir).unwrap();
    std::fs::write(h.state_dir.join("vaire.lock"), "").unwrap();
    let rep = sync(&h, two_source_run("n"), now(), 0).await;
    assert!(!rep.another_run_active);
    assert_eq!(rep.written, 1);
}

#[tokio::test]
async fn held_lock_exits_quietly() {
    let h = harness("2026-11-01", 20, 6);
    std::fs::create_dir_all(&h.state_dir).unwrap();
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(h.state_dir.join("vaire.lock")).unwrap();
    let mut lock = fd_lock::RwLock::new(f);
    let _held = lock.try_write().unwrap();

    let r = two_source_run("n");
    let log = r.log.clone();
    let rep = sync(&h, r, now(), 0).await;
    assert!(rep.another_run_active);
    assert_eq!(rep.written, 0);
    assert!(log.lock().unwrap().is_empty(), "no source or calendar call");
    assert!(md_files(&h.root.join("meetings")).is_empty());
}

#[tokio::test]
async fn running_marker_is_written_only_by_the_lock_holder() {
    let h = harness("2026-11-01", 20, 6);
    std::fs::create_dir_all(&h.state_dir).unwrap();
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(h.state_dir.join("vaire.lock")).unwrap();
    let mut lock = fd_lock::RwLock::new(f);
    let _held = lock.try_write().unwrap();

    let rep = sync(&h, two_source_run("n"), now(), 0).await;
    assert!(rep.another_run_active);
    assert!(!h.state_dir.join(vaire::status::RUNNING_FILE).exists());
}

#[tokio::test]
async fn running_marker_is_removed_when_the_run_ends() {
    let h = harness("2026-11-01", 20, 6);
    let rep = sync(&h, two_source_run("n"), now(), 0).await;
    assert!(!rep.another_run_active);
    assert!(!h.state_dir.join(vaire::status::RUNNING_FILE).exists());
}

fn backfill_meetings() -> Run {
    let mk = |id: &str, start: &str| ok(cand(Granola, id, &format!("Backfill {id}"), start), &format!("notes {id}"));
    Run::new(vec![]).source(
        Granola,
        vec![
            mk("d29a", "2026-11-29T09:00:00-08:00"),
            mk("d28a", "2026-11-28T09:00:00-08:00"),
            mk("d28b", "2026-11-28T11:00:00-08:00"),
            mk("d28c", "2026-11-28T15:00:00-08:00"),
            mk("d27a", "2026-11-27T09:00:00-08:00"),
        ],
    )
}

#[tokio::test]
async fn backfill_never_splits_day() {
    let h = harness("2026-11-01", 2, 6);
    let rep = sync(&h, backfill_meetings(), now(), 1).await;
    // Limit 2: Nov 29 (1), then Nov 28 reaches the limit and the rest of that day comes too.
    assert_eq!(rep.written, 4, "{rep:?}");
    let st = load_state(&h.root).unwrap();
    let keys: Vec<&String> = st.index.keys().collect();
    assert!(!keys.iter().any(|k| k.contains("d27a")), "{keys:?}");
    assert_eq!(st.backfill_cursor, Some(day(2026, 11, 28)));
    assert_eq!(rep.backfill_cursor, Some(day(2026, 11, 28)));

    // The next run continues below the cursor.
    let rep2 = sync(&h, backfill_meetings(), now() + Duration::hours(1), 1).await;
    let st = load_state(&h.root).unwrap();
    assert!(st.index.keys().any(|k| k.contains("d27a")), "{rep2:?}");
}

#[tokio::test]
async fn backfill_exhausted_sets_cursor_to_start() {
    let h = harness("2026-11-25", 10, 6);
    let rep = sync(&h, backfill_meetings(), now(), 1).await;
    assert_eq!(rep.written, 5, "{rep:?}");
    let st = load_state(&h.root).unwrap();
    assert_eq!(st.backfill_cursor, Some(day(2026, 11, 25)));
    let w = vaire::state::compute_window(&st, &h.cfg, now());
    assert!(w.backfill.is_none(), "backfill complete");
}

#[tokio::test]
async fn push_rejected_retries_once() {
    let h = harness("2026-11-01", 20, 6);
    // Another device pushes after our pull, before our push.
    let other = h.base.join("other-clone");
    git(&h.base, &["clone", "-q", h.remote.to_str().unwrap(), other.to_str().unwrap()]);
    let other2 = other.clone();
    let fired = Arc::new(AtomicUsize::new(0));
    let fired2 = fired.clone();
    let mut r = two_source_run("n");
    r.hook = Some(Arc::new(move || {
        if fired2.fetch_add(1, Ordering::SeqCst) == 0 {
            std::fs::write(other2.join("phone.md"), "from another device\n").unwrap();
            git(&other2, &["add", "phone.md"]);
            git(&other2, &["commit", "-q", "-m", "phone edit"]);
            git(&other2, &["push", "-q", "origin", "HEAD:main"]);
        }
    }));
    let rep = sync(&h, r, now(), 0).await;
    assert!(rep.pushed, "{rep:?}");
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let log = git(&h.remote, &["log", "--format=%s", "main"]);
    assert!(log.contains("phone edit") && log.contains("vaire: 1 written"), "{log}");
    assert_eq!(git(&h.remote, &["rev-parse", "main"]).trim(), rep.commit.unwrap());
}

#[tokio::test]
async fn pending_source_meeting_skipped_not_degraded() {
    let h = harness("2026-11-01", 20, 6);
    let r = Run::new(vec![]).source(
        Granola,
        vec![
            Item { cand: cand(Granola, "live1", "Still going", "2026-12-02T09:00:00-08:00"), fetch: Fetch::Pending },
            ok(cand(Granola, "done1", "Finished", "2026-12-02T11:00:00-08:00"), "done notes"),
        ],
    );
    let rep = sync(&h, r, now(), 0).await;
    assert_eq!(rep.written, 1);
    assert!(!rep.degraded);
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let st = load_state(&h.root).unwrap();
    assert!(st.index.contains_key("unsched-granola-done1"));
    assert!(!st.index.contains_key("unsched-granola-live1"));
    assert_eq!(st.last_successful_run, Some(now()));
}

// ------------------------------------------------------------------ carry-overs

/// Carry-over 1: a failed fetch is one meeting's error, not a degraded run.
#[tokio::test]
async fn failed_fetch_is_meeting_error_not_degraded() {
    let h = harness("2026-11-01", 20, 6);
    let r = Run::new(vec![]).source(
        Granola,
        vec![
            Item { cand: cand(Granola, "bad1", "Broken", "2026-12-02T09:00:00-08:00"), fetch: Fetch::Failed },
            ok(cand(Granola, "good1", "Fine", "2026-12-02T11:00:00-08:00"), "fine notes"),
        ],
    );
    let rep = sync(&h, r, now(), 0).await;
    assert!(!rep.degraded);
    assert_eq!(rep.per_source.get(&Granola), Some(&SourceStatus::Ok));
    assert_eq!(rep.errors.len(), 1, "{:?}", rep.errors);
    assert!(rep.errors[0].contains("bad1"));
    assert_eq!(rep.written, 1);
    assert_eq!(
        load_state(&h.root).unwrap().last_successful_run,
        Some(now())
    );
}

/// Carry-over 2: every fetch failed, so the source counts as unavailable.
#[tokio::test]
async fn all_fetches_failed_marks_source_unavailable() {
    let h = harness("2026-11-01", 20, 6);
    let r = Run::new(vec![]).source(
        Granola,
        vec![
            Item { cand: cand(Granola, "bad1", "Broken", "2026-12-02T09:00:00-08:00"), fetch: Fetch::Failed },
            Item { cand: cand(Granola, "bad2", "Broken too", "2026-12-02T11:00:00-08:00"), fetch: Fetch::Failed },
        ],
    );
    let rep = sync(&h, r, now(), 0).await;
    assert!(rep.degraded);
    assert_eq!(rep.per_source.get(&Granola), Some(&SourceStatus::Unavailable));
    assert_eq!(load_state(&h.root).unwrap().last_successful_run, None);
}

/// Carry-over 1/5: an Unavailable fetch makes the source unavailable for the run; an open
/// meeting keeps its sections.
#[tokio::test]
async fn unavailable_fetch_keeps_sections() {
    let h = harness("2026-11-01", 20, 6);
    sync(&h, two_source_run("granola notes one"), now(), 0).await;
    let r = Run::new(vec![event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00")])
        .source(Granola, vec![Item { cand: cand(Granola, "g1", "Weekly", "2026-12-02T10:00:00-08:00"), fetch: Fetch::Unavailable }])
        .source(Gemini, vec![ok(cand(Gemini, "doc1", "Weekly", "2026-12-02T10:00:00-08:00"), "gemini notes one")]);
    let rep = sync(&h, r, now() + Duration::hours(1), 0).await;
    assert!(rep.degraded);
    assert_eq!(rep.per_source.get(&Granola), Some(&SourceStatus::Unavailable));
    let text = only_file(&h);
    assert!(text.contains("granola notes one") && text.contains("[10:00] A: first"));
    assert!(text.contains("granola: unavailable"), "{text}");
}

/// Carry-over 3: a render error is one meeting's error; the run goes on.
#[tokio::test]
async fn render_error_is_per_meeting() {
    let h = harness("2026-11-01", 20, 6);
    let r = Run::new(vec![]).source(
        Granola,
        vec![
            ok(cand(Granola, "clash", "Clash", "2026-12-02T09:00:00-08:00"), "before\n<!-- vaire:end -->\nafter"),
            ok(cand(Granola, "fine", "Fine", "2026-12-02T11:00:00-08:00"), "fine notes"),
        ],
    );
    let rep = sync(&h, r, now(), 0).await;
    assert_eq!(rep.written, 1);
    assert_eq!(rep.errors.len(), 1, "{:?}", rep.errors);
    assert!(rep.errors[0].contains("unsched-granola-clash"));
    assert!(!rep.errors[0].contains("before"), "content-free");
}

/// Carry-over 4: a reachable source that simply doesn't return an open meeting keeps its section.
#[tokio::test]
async fn absent_source_keeps_section() {
    let h = harness("2026-11-01", 20, 6);
    sync(&h, two_source_run("granola notes one"), now(), 0).await;
    let mut g = fetched(Some("granola notes one"));
    g.transcript = Some(verbatim("[10:00] A: first\n", 17));
    let r = Run::new(vec![event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00")])
        .source(Granola, vec![Item { cand: cand(Granola, "g1", "Weekly", "2026-12-02T10:00:00-08:00"), fetch: Fetch::Ok(g) }])
        .source(Gemini, vec![]);
    let rep = sync(&h, r, now() + Duration::hours(1), 0).await;
    assert!(!rep.degraded);
    let text = only_file(&h);
    assert!(text.contains("gemini notes one"), "absence is not deletion");
}

/// Carry-over 4: only an explicit "no notes" from a reachable source drops the section.
#[tokio::test]
async fn explicit_no_notes_drops_section() {
    let h = harness("2026-11-01", 20, 6);
    sync(&h, two_source_run("granola notes one"), now(), 0).await;
    let mut g = fetched(Some("granola notes one"));
    g.transcript = Some(verbatim("[10:00] A: first\n", 17));
    let r = Run::new(vec![event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00")])
        .source(Granola, vec![Item { cand: cand(Granola, "g1", "Weekly", "2026-12-02T10:00:00-08:00"), fetch: Fetch::Ok(g) }])
        .source(Gemini, vec![Item { cand: cand(Gemini, "doc1", "Weekly", "2026-12-02T10:00:00-08:00"), fetch: Fetch::Ok(fetched(None)) }]);
    sync(&h, r, now() + Duration::hours(1), 0).await;
    let text = only_file(&h);
    assert!(!text.contains("gemini notes one"));
    assert!(text.contains("gemini: no_notes"), "{text}");
}

/// Carry-over 5: a re-fetch that would downgrade verbatim to linked keeps the transcript.
#[tokio::test]
async fn transcript_downgrade_keeps_verbatim() {
    let h = harness("2026-11-01", 20, 6);
    sync(&h, two_source_run("granola notes one"), now(), 0).await;
    let mut g = fetched(Some("granola notes one"));
    g.transcript = Some(verbatim("[10:00] A: first, longer now\n", 999)); // length mismatch
    let r = Run::new(vec![event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00")])
        .source(Granola, vec![Item { cand: cand(Granola, "g1", "Weekly", "2026-12-02T10:00:00-08:00"), fetch: Fetch::Ok(g) }])
        .source(Gemini, vec![ok(cand(Gemini, "doc1", "Weekly", "2026-12-02T10:00:00-08:00"), "gemini notes one")]);
    sync(&h, r, now() + Duration::hours(1), 0).await;
    let text = only_file(&h);
    assert!(text.contains("[10:00] A: first\n"));
    assert!(!text.contains("longer now"));
    assert!(text.contains("transcript: verbatim"));
    let e = load_state(&h.root).unwrap().index["evt1_20261202T180000Z"].clone();
    assert_eq!(e.transcript_chars, Some(17), "from the index, not re-derived from the file");
}

/// Carry-over 6: an unscheduled open meeting whose only source is down, whose file the owner
/// moved, is found by its index source IDs and keeps every section.
#[tokio::test]
async fn moved_file_found_by_index_source_ids_when_all_sources_kept() {
    let h = harness("2026-11-01", 20, 6);
    let mut f = fetched(Some("solo notes"));
    f.signals = vec![Signal::GranolaCapturedByMe];
    let r = Run::new(vec![]).source(Granola, vec![Item { cand: cand(Granola, "solo1", "Solo", "2026-12-02T09:00:00-08:00"), fetch: Fetch::Ok(f) }]);
    sync(&h, r, now(), 0).await;
    let files = md_files(&h.root.join("meetings"));
    let moved_to = h.root.join("meetings/renamed by rodion.md");
    std::fs::rename(&files[0], &moved_to).unwrap();
    // Age the moved file so it isn't a live edit.
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(t("2026-11-01T00:00:00Z").timestamp() as u64);
    std::fs::File::options().write(true).open(&moved_to).unwrap().set_modified(old).unwrap();

    let rep = sync(&h, Run::new(vec![]).down(Granola), now() + Duration::hours(1), 0).await;
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(rep.moved, 1, "re-rendered from the moved file: {rep:?}");
    let files = md_files(&h.root.join("meetings"));
    assert_eq!(files.len(), 1, "no duplicate file: {files:?}");
    assert_ne!(files[0], moved_to);
    let text = std::fs::read_to_string(&files[0]).unwrap();
    assert!(text.contains("solo notes"));
    assert!(text.contains("granola: unavailable"), "{text}");
    assert!(text.contains("owner_attended: true"), "kept signals: {text}");
    let st = load_state(&h.root).unwrap();
    assert_eq!(st.index["unsched-granola-solo1"].source_ids.get(&Granola).map(String::as_str), Some("solo1"));
}

/// Carry-over 7: calendar first, then Gemini gets the calendar's doc IDs, then sources list.
#[tokio::test]
async fn calendar_listed_before_sources_and_docs_passed() {
    let h = harness("2026-11-01", 20, 6);
    let mut e = event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00");
    e.gemini_doc_ids = vec!["docA".into()];
    let r = Run::new(vec![e]).source(Gemini, vec![ok(cand(Gemini, "docA", "Weekly", "2026-12-02T10:00:00-08:00"), "g")]);
    let log = r.log.clone();
    sync(&h, r, now(), 0).await;
    let log = log.lock().unwrap().clone();
    let pos = |s: &str| log.iter().position(|l| l == s).unwrap_or_else(|| panic!("{s} missing in {log:?}"));
    assert!(pos("calendar") < pos("docs:gemini:docA"));
    assert!(pos("docs:gemini:docA") < pos("list:gemini"));
}

/// Carry-over 8: the calendar query covers open spans, so an open meeting older than the
/// recent window still matches its event.
#[tokio::test]
async fn calendar_covers_open_spans() {
    let h = harness("2026-11-01", 20, 0);
    sync(&h, two_source_run("granola notes one"), now(), 0).await;
    // Two days later, with no overlap, the recent window starts after the meeting.
    let mut st = load_state(&h.root).unwrap();
    st.last_successful_run = Some(t("2026-12-03T09:00:00-08:00"));
    save_state(&h.root, &st).unwrap();
    git(&h.root, &["commit", "-q", "-am", "advance"]);
    let r = two_source_run("granola notes updated");
    let calls = r.calendar_calls.clone();
    let rep = sync(&h, r, t("2026-12-03T10:00:00-08:00"), 0).await;
    let start = t("2026-12-02T10:00:00-08:00").with_timezone(&Utc);
    assert!(calls.lock().unwrap().iter().any(|(f, to)| *f <= start && start <= *to), "open span queried");
    assert_eq!(rep.written, 1, "{rep:?}");
    let text = only_file(&h);
    assert!(text.contains("granola notes updated"));
    assert!(text.contains("unscheduled: false"));
}

/// Carry-over 9: matching warnings go into the report.
#[tokio::test]
async fn matching_warnings_reported() {
    let h = harness("2026-11-01", 20, 6);
    let mut st = vaire::state::State::default();
    for k in ["k1", "k2"] {
        st.index.insert(
            k.into(),
            IndexEntry {
                path: format!("meetings/{k}.md"),
                status: "open".into(),
                end: t("2026-12-02T09:30:00-08:00"),
                source_ids: BTreeMap::from([(Granola, "dup".to_string())]),
                transcript_chars: None,
                transcript_source: None,
                extraction_hash: None,
                written_mtime: None,
                complete: false,
                notes_hashes: BTreeMap::new(),
            },
        );
    }
    save_state(&h.root, &st).unwrap();
    let r = Run::new(vec![]).source(Granola, vec![ok(cand(Granola, "dup", "Dup", "2026-12-02T09:00:00-08:00"), "n")]);
    let rep = sync(&h, r, now(), 0).await;
    assert_eq!(rep.warnings.len(), 1, "{:?}", rep.warnings);
}

/// Carry-over 10 and the enabled flags: one Granola source per run, disabled sources left out.
#[test]
fn deps_from_config_honours_enabled() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(
        &p,
        "notes_repo_path = \"/nonexistent/notes\"\nowner_name = \"Test Owner\"\nowner_emails = [\"owner@example.com\"]\n\
         timezone = \"America/Los_Angeles\"\n[google]\nclient_file = \"/nonexistent/client.json\"\n\
         [sources.gemini]\nenabled = false\n[sources.yogurt]\nenabled = false\n",
    )
    .unwrap();
    let cfg = load_config(&p).unwrap();
    let deps = deps_from_config(&cfg).unwrap();
    let names: Vec<SourceName> = deps.sources.iter().map(|s| s.name()).collect();
    // The notes folder is not a repository with a remote, so Claude Meetings is left out.
    assert_eq!(names, vec![Granola]);
    assert!(deps.git);
}

/// Carry-over 11: owner emails compare case-insensitively.
#[tokio::test]
async fn owner_email_case_insensitive() {
    let h = harness("2026-11-01", 20, 6);
    let mut e = event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00");
    e.attendees[0].email = Some("OWNER@Example.COM".into());
    e.self_response = None;
    let r = Run::new(vec![e]).source(Granola, vec![ok(cand(Granola, "g1", "Weekly", "2026-12-02T10:00:00-08:00"), "n")]);
    sync(&h, r, now(), 0).await;
    assert!(only_file(&h).contains("owner_invited: true"));
}

/// Git off: nothing committed.
#[tokio::test]
async fn git_disabled_leaves_repo_alone() {
    let h = harness("2026-11-01", 20, 6);
    let mut deps = two_source_run("n").deps(&h);
    deps.git = false;
    let rep = run(&h.cfg, deps, now(), 0).await.unwrap();
    assert_eq!(rep.written, 1);
    assert!(rep.commit.is_none() && !rep.pushed);
    assert_eq!(git(&h.root, &["log", "--format=%s"]).trim(), "init");
}

/// CLI: bad arguments exit 2; a fatal error (missing config) exits 1 with nothing on stdout.
#[test]
fn cli_exit_codes() {
    let bin = env!("CARGO_BIN_EXE_vaire");
    let logs = tempfile::tempdir().unwrap();
    let bad = Command::new(bin).args(["sync", "--backfill-batches", "x"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    let missing = Command::new(bin).env("VAIRE_LOG_DIR", logs.path()).args(["sync", "--config", "/nonexistent/vaire/config.toml"]).output().unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
}

// ------------------------------------------------------------------ fix round 1

fn set_last_run(h: &H, at: DateTime<FixedOffset>) {
    let mut st = load_state(&h.root).unwrap();
    st.last_successful_run = Some(at);
    save_state(&h.root, &st).unwrap();
}

fn old_meeting_run(granola_down: bool) -> Run {
    let r = Run::new(vec![event("evt9_20261129T180000Z", "Old one", "2026-11-29T10:00:00-08:00")]);
    let r = if granola_down { r.down(Granola) } else { r.source(Granola, vec![]) };
    r.source(Gemini, vec![ok(cand(Gemini, "doc9", "Old one", "2026-11-29T10:00:00-08:00"), "old gemini notes")])
}

/// Fix 1 (C1): a source down this run keeps a 3-day-old meeting open, even if that source
/// never had the meeting; with every source fine it goes final.
#[tokio::test]
async fn source_down_keeps_old_meeting_open() {
    let h = harness("2026-11-01", 20, 6);
    set_last_run(&h, t("2026-11-28T12:00:00-08:00"));
    let rep = sync(&h, old_meeting_run(true), now(), 0).await;
    assert_eq!(rep.written, 1, "{rep:?}");
    let e = load_state(&h.root).unwrap().index["evt9_20261129T180000Z"].clone();
    assert_eq!(e.status, "open");
    assert!(!e.complete);
    let text = only_file(&h);
    assert!(text.contains("status: open"));
    assert!(text.contains("granola: unavailable"), "{text}");
}

#[tokio::test]
async fn all_sources_fine_finalizes_old_meeting() {
    let h = harness("2026-11-01", 20, 6);
    set_last_run(&h, t("2026-11-28T12:00:00-08:00"));
    sync(&h, old_meeting_run(false), now(), 0).await;
    let e = load_state(&h.root).unwrap().index["evt9_20261129T180000Z"].clone();
    assert_eq!(e.status, "final");
    assert!(e.complete);
}

/// Fix 1 (Minor 3): a meeting re-rendered from its file alone is never complete.
#[tokio::test]
async fn rerender_from_file_is_never_complete() {
    let h = harness("2026-11-01", 20, 6);
    let r = Run::new(vec![]).source(Granola, vec![ok(cand(Granola, "solo2", "Solo", "2026-12-02T09:00:00-08:00"), "solo")]);
    sync(&h, r, now(), 0).await;
    // Three days later every source is reachable but none returns it.
    let rep = sync(&h, Run::new(vec![]).source(Granola, vec![]), t("2026-12-05T10:00:00-08:00"), 0).await;
    assert!(!rep.degraded);
    let e = load_state(&h.root).unwrap().index["unsched-granola-solo2"].clone();
    assert_eq!(e.status, "open");
    assert!(!e.complete);
}

/// Fix 2 (I1): an autostash that can't be re-applied blocks commit and push; the stash stays.
#[tokio::test]
async fn autostash_conflict_commits_nothing() {
    let h = harness("2026-11-01", 20, 6);
    std::fs::create_dir_all(h.root.join("meetings")).unwrap();
    std::fs::write(h.root.join("meetings/rodion.md"), "base\n").unwrap();
    git(&h.root, &["add", "meetings/rodion.md"]);
    git(&h.root, &["commit", "-q", "-m", "rodion base"]);
    git(&h.root, &["push", "-q"]);
    let other = h.base.join("phone");
    git(&h.base, &["clone", "-q", h.remote.to_str().unwrap(), other.to_str().unwrap()]);
    std::fs::write(other.join("meetings/rodion.md"), "phone edit\n").unwrap();
    git(&other, &["commit", "-q", "-am", "phone"]);
    git(&other, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::write(h.root.join("meetings/rodion.md"), "laptop edit\n").unwrap();

    let rep = sync(&h, two_source_run("n"), now(), 0).await;
    assert!(rep.commit.is_none() && !rep.pushed, "{rep:?}");
    assert!(rep.errors.iter().any(|e| e.contains("autostash")), "{:?}", rep.errors);
    assert!(!git(&h.root, &["stash", "list"]).trim().is_empty(), "stash kept");
    assert!(!git(&h.root, &["log", "--format=%s"]).contains("vaire:"));
    assert!(!git(&h.remote, &["log", "--format=%s", "main"]).contains("vaire:"));
    // Git leaves the conflicted path unmerged; vaire never staged it (or anything else).
    assert_eq!(git(&h.root, &["diff", "--name-only", "--diff-filter=U"]).trim(), "meetings/rodion.md");
    assert_eq!(git(&h.root, &["diff", "--cached", "--name-only"]).trim(), "meetings/rodion.md");
    assert!(!git(&h.root, &["log", "-p", "--all"]).contains("<<<<<<<"), "no conflict markers committed");
}

/// Fix 2 (I2): a rebase the owner started is left alone and nothing is committed.
#[tokio::test]
async fn existing_rebase_left_alone() {
    let h = harness("2026-11-01", 20, 6);
    let other = h.base.join("phone");
    git(&h.base, &["clone", "-q", h.remote.to_str().unwrap(), other.to_str().unwrap()]);
    std::fs::write(other.join("README.md"), "phone\n").unwrap();
    git(&other, &["commit", "-q", "-am", "phone"]);
    git(&other, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::write(h.root.join("README.md"), "laptop\n").unwrap();
    git(&h.root, &["commit", "-q", "-am", "laptop"]);
    let st = Command::new("git").args(["pull", "--rebase", "-q"]).current_dir(&h.root).output().unwrap();
    assert!(!st.status.success(), "setup: rebase conflict expected");
    let rebase_dir = h.root.join(git(&h.root, &["rev-parse", "--git-path", "rebase-merge"]).trim());
    assert!(rebase_dir.exists());

    let rep = sync(&h, two_source_run("n"), now(), 0).await;
    assert!(rep.errors.iter().any(|e| e.contains("git: repository busy")), "{:?}", rep.errors);
    assert!(rebase_dir.exists(), "the owner's rebase is still in progress");
    assert!(rep.commit.is_none() && !rep.pushed);
    assert!(!git(&h.root, &["log", "--all", "--format=%s"]).contains("vaire:"));
}

/// Fix 3 (I3): the cursor stops at a day with a failed fetch, plus one, so it is redone.
#[tokio::test]
async fn backfill_cursor_stops_before_failed_day() {
    let h = harness("2026-11-01", 10, 6);
    let mk = |id: &str, start: &str| ok(cand(Granola, id, &format!("Backfill {id}"), start), &format!("notes {id}"));
    let r = Run::new(vec![]).source(
        Granola,
        vec![
            mk("d29a", "2026-11-29T09:00:00-08:00"),
            mk("d28a", "2026-11-28T09:00:00-08:00"),
            Item { cand: cand(Granola, "d28x", "Broken", "2026-11-28T13:00:00-08:00"), fetch: Fetch::Failed },
            mk("d27a", "2026-11-27T09:00:00-08:00"),
        ],
    );
    let rep = sync(&h, r, now(), 1).await;
    let st = load_state(&h.root).unwrap();
    assert_eq!(st.backfill_cursor, Some(day(2026, 11, 29)), "{rep:?}");
    assert!(st.index.contains_key("unsched-granola-d29a"));
    assert!(!st.index.contains_key("unsched-granola-d27a"), "no older day after the failed one");
}

/// Fix 3 (I3): a source down stops backfill at the first day processed.
#[tokio::test]
async fn backfill_cursor_held_while_source_down() {
    let h = harness("2026-11-01", 10, 6);
    let r = backfill_meetings().down(Gemini);
    sync(&h, r, now(), 1).await;
    let st = load_state(&h.root).unwrap();
    // First pass: before = since (Dec 1 14:00), so the first day is Dec 1; cursor Dec 2.
    assert_eq!(st.backfill_cursor, Some(day(2026, 12, 2)));
    assert!(!st.index.keys().any(|k| k.contains("d2")), "{:?}", st.index.keys());
}

/// Fix 5 (Minor 1): a section switching fresh -> kept -> fresh does not re-extract.
#[tokio::test]
async fn fresh_to_kept_does_not_reextract() {
    let h = harness("2026-11-01", 20, 6);
    let notes = "## Summary\n### Detail\nthe gemini notes";
    let mk = |gemini: bool| {
        let r = Run::new(vec![event("evt1_20261202T180000Z", "Weekly", "2026-12-02T10:00:00-08:00")])
            .source(Granola, vec![ok(cand(Granola, "g1", "Weekly", "2026-12-02T10:00:00-08:00"), "granola notes")]);
        if gemini {
            r.source(Gemini, vec![ok(cand(Gemini, "doc1", "Weekly", "2026-12-02T10:00:00-08:00"), notes)])
        } else {
            r.down(Gemini)
        }
    };
    let r1 = mk(true);
    let calls = r1.extractor.calls.clone();
    sync(&h, r1, now(), 0).await;
    let mut r2 = mk(false);
    r2.extractor.calls = calls.clone();
    sync(&h, r2, now() + Duration::hours(1), 0).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1, "kept section hashes like its fresh text");
    let mut r3 = mk(true);
    r3.extractor.calls = calls.clone();
    sync(&h, r3, now() + Duration::hours(2), 0).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// Fix 6 (Minor 4): a live-edited file costs no extraction.
#[tokio::test]
async fn live_edit_skips_extraction() {
    let h = harness("2026-11-01", 20, 6);
    let r1 = two_source_run("granola notes one");
    let calls = r1.extractor.calls.clone();
    sync(&h, r1, now(), 0).await;
    let f = md_files(&h.root.join("meetings")).remove(0);
    let later = now() + Duration::hours(1);
    let edited = std::time::UNIX_EPOCH + std::time::Duration::from_secs((later - Duration::minutes(2)).timestamp() as u64);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(edited).unwrap();
    let mut r2 = two_source_run("granola notes CHANGED");
    r2.extractor.calls = calls.clone();
    let rep = sync(&h, r2, later, 0).await;
    assert_eq!(rep.skipped_live_edit, 1, "{rep:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no LLM call for a meeting that won't be written");
}

/// Fix 7 (Minor 9): log lines in the writer and sync name keys only, never paths or titles.
#[test]
fn log_lines_are_content_free() {
    for f in ["src/writer.rs", "src/sync.rs"] {
        let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(f)).unwrap();
        for line in text.lines().filter(|l| l.contains("eprintln!")) {
            let args = line.split("eprintln!").nth(1).unwrap();
            let holes: Vec<&str> = args.match_indices('{').map(|(i, _)| &args[i..]).collect();
            for h in holes {
                assert!(h.starts_with("{key}"), "{f}: {line}");
            }
        }
    }
}

/// Fix 8 (Minor 2): an open entry whose file is gone is dropped after the force-final age.
#[tokio::test]
async fn missing_file_open_entry_dropped_after_force_final_age() {
    let h = harness("2026-11-01", 20, 6);
    let mut st = vaire::state::State::default();
    for (k, end) in [("old-gone", "2026-11-10T10:00:00-08:00"), ("young-gone", "2026-11-30T10:00:00-08:00")] {
        st.index.insert(
            k.into(),
            IndexEntry {
                path: format!("meetings/{k}.md"),
                status: "open".into(),
                end: t(end),
                source_ids: BTreeMap::from([(Granola, format!("id-{k}"))]),
                transcript_chars: None,
                transcript_source: None,
                extraction_hash: None,
                written_mtime: None,
                complete: false,
                notes_hashes: BTreeMap::new(),
            },
        );
    }
    save_state(&h.root, &st).unwrap();
    let rep = sync(&h, Run::new(vec![]).source(Granola, vec![]), now(), 0).await;
    let st = load_state(&h.root).unwrap();
    assert!(!st.index.contains_key("old-gone"));
    assert_eq!(st.index["young-gone"].status, "open");
    assert!(rep.warnings.iter().any(|w| w.contains("old-gone")), "{:?}", rep.warnings);
    assert!(!rep.warnings.iter().any(|w| w.contains("young-gone")));
}

// ------------------------------------------------------------------ fix round 2

/// Fix round 2, item 1: Yogurt enabled but not installed is left out of the sources and
/// reported as not_installed.
#[test]
fn deps_from_config_skips_uninstalled_yogurt() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(
        &p,
        "notes_repo_path = \"/nonexistent/notes\"\nowner_name = \"Test Owner\"\nowner_emails = [\"owner@example.com\"]\n\
         timezone = \"America/Los_Angeles\"\n[google]\nclient_file = \"/nonexistent/client.json\"\n\
         [sources.claude_meetings]\nenabled = false\n\
         [sources.yogurt]\nenabled = true\nmcp_path = \"/nonexistent/yogurt-mcp\"\n",
    )
    .unwrap();
    let deps = deps_from_config(&load_config(&p).unwrap()).unwrap();
    let names: Vec<SourceName> = deps.sources.iter().map(|s| s.name()).collect();
    assert!(!names.contains(&Yogurt), "{names:?}");
    assert_eq!(deps.not_installed, vec![Yogurt]);
}

/// Fix round 2, item 1: a not-installed source neither degrades the run nor holds backfill.
#[tokio::test]
async fn not_installed_source_is_not_degraded_and_backfill_advances() {
    let h = harness("2026-11-01", 2, 6);
    let mut r = backfill_meetings();
    r.not_installed = vec![Yogurt];
    let rep = sync(&h, r, now(), 1).await;
    assert!(!rep.degraded, "{rep:?}");
    assert_eq!(rep.per_source.get(&Yogurt), Some(&SourceStatus::NotInstalled));
    assert!(rep.warnings.iter().any(|w| w.contains("yogurt") && w.contains("not installed")), "{:?}", rep.warnings);
    assert_eq!(load_state(&h.root).unwrap().backfill_cursor, Some(day(2026, 11, 28)));
    assert_eq!(
        load_state(&h.root).unwrap().last_successful_run,
        Some(now())
    );
}

/// Fix round 2, item 2: a final meeting whose fetch always fails is never fetched and never
/// holds the backfill cursor.
#[tokio::test]
async fn final_meeting_failing_fetch_does_not_hold_cursor() {
    let h = harness("2026-11-25", 10, 6);
    let mut st = vaire::state::State::default();
    st.index.insert(
        "unsched-granola-d28x".into(),
        IndexEntry {
            path: "meetings/x.md".into(),
            status: "final".into(),
            end: t("2026-11-28T13:30:00-08:00"),
            source_ids: BTreeMap::from([(Granola, "d28x".to_string())]),
            transcript_chars: None,
            transcript_source: None,
            extraction_hash: None,
            written_mtime: None,
            complete: true,
            notes_hashes: BTreeMap::new(),
        },
    );
    save_state(&h.root, &st).unwrap();
    let mut r = backfill_meetings();
    r.sources[0].items.push(Item { cand: cand(Granola, "d28x", "Done", "2026-11-28T13:00:00-08:00"), fetch: Fetch::Failed });
    let log = r.log.clone();
    let rep = sync(&h, r, now(), 1).await;
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert!(!log.lock().unwrap().iter().any(|l| l == "fetch:d28x"), "final key not fetched");
    assert_eq!(load_state(&h.root).unwrap().backfill_cursor, Some(day(2026, 11, 25)), "{rep:?}");
}

/// Final review I2 (small part): with Claude Meetings on, a failed `git pull` means inbox files
/// may be missing, so the run is degraded: the window and the backfill cursor do not advance.
#[tokio::test]
async fn failed_pull_with_claude_meetings_holds_window_and_cursor() {
    let h = harness("2026-11-01", 10, 6);
    git(&h.root, &["remote", "set-url", "origin", h.base.join("missing.git").to_str().unwrap()]);
    let r = backfill_meetings().source(ClaudeMeetings, vec![]);
    let rep = sync(&h, r, now(), 1).await;
    assert!(rep.degraded, "{rep:?}");
    assert!(rep.errors.iter().any(|e| e.starts_with("git pull")), "{:?}", rep.errors);
    let st = load_state(&h.root).unwrap();
    assert_eq!(st.last_successful_run, None, "window not advanced");
    // Same as a source being down: the cursor stays at the first day, nothing older is taken.
    assert_eq!(st.backfill_cursor, Some(day(2026, 12, 2)));
    assert!(!st.index.keys().any(|k| k.contains("d2")), "{:?}", st.index.keys());
}

/// Without Claude Meetings nothing is read from the pulled repo, so a failed pull stays an error
/// only and the window advances.
#[tokio::test]
async fn failed_pull_without_claude_meetings_still_advances() {
    let h = harness("2026-11-01", 10, 6);
    git(&h.root, &["remote", "set-url", "origin", h.base.join("missing.git").to_str().unwrap()]);
    let rep = sync(&h, backfill_meetings(), now(), 1).await;
    assert!(!rep.degraded, "{rep:?}");
    assert!(rep.errors.iter().any(|e| e.starts_with("git pull")), "{:?}", rep.errors);
    let st = load_state(&h.root).unwrap();
    assert_eq!(st.last_successful_run, Some(now()));
    assert_eq!(st.backfill_cursor, Some(day(2026, 11, 1)));
}

// ------------------------------------------------------------------ optional git

#[tokio::test]
async fn plain_folder_writes_files_without_git_or_errors() {
    let h = plain_harness();
    let rep = sync(&h, two_source_run("n"), now(), 0).await;
    assert_eq!(rep.written, 1, "{rep:?}");
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert!(!rep.degraded, "{rep:?}");
    assert!(rep.commit.is_none() && !rep.pushed, "{rep:?}");
    assert!(!h.root.join(".git").exists());
    assert_eq!(md_files(&h.root.join("meetings")).len(), 1);
}

#[tokio::test]
async fn nested_folder_never_commits_into_the_outer_repo() {
    let h = nested_harness();
    let outer = h.root.parent().unwrap().to_path_buf();
    let rep = sync(&h, two_source_run("n"), now(), 0).await;
    assert_eq!(rep.written, 1, "{rep:?}");
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert!(!rep.degraded, "{rep:?}");
    assert!(rep.commit.is_none() && !rep.pushed, "{rep:?}");
    assert_eq!(git(&outer, &["rev-list", "--count", "HEAD"]).trim(), "1");
    let status = git(&outer, &["status", "--porcelain"]);
    assert!(status.contains("?? notes/"), "{status}");
}

#[tokio::test]
async fn repo_without_remote_commits_and_does_not_push_or_error() {
    let h = local_repo_harness();
    let rep = sync(&h, two_source_run("n"), now(), 0).await;
    assert_eq!(rep.written, 1, "{rep:?}");
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert!(!rep.degraded, "{rep:?}");
    assert!(!rep.pushed, "{rep:?}");
    let commit = rep.commit.clone().expect("committed locally");
    assert_eq!(git(&h.root, &["rev-parse", "HEAD"]).trim(), commit);
    assert_eq!(git(&h.root, &["rev-list", "--count", "HEAD"]).trim(), "2");
}

/// A skipped pull is not a failed one: with Claude Meetings in the run it must not hold the window.
#[tokio::test]
async fn plain_folder_with_claude_meetings_source_is_not_stale() {
    let h = plain_harness();
    let r = backfill_meetings().source(ClaudeMeetings, vec![]);
    let rep = sync(&h, r, now(), 1).await;
    assert!(!rep.degraded, "{rep:?}");
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(
        load_state(&h.root).unwrap().last_successful_run,
        Some(now())
    );
}

#[test]
fn claude_meetings_in_plain_folder_is_a_warning_not_an_error() {
    let h = plain_harness();
    assert!(!vaire::sync::claude_meetings_usable(&h.root));
    let mut cfg = h.cfg.clone();
    cfg.sources.claude_meetings.enabled = true;
    cfg.sources.yogurt.enabled = false;
    let deps = deps_from_config(&cfg).unwrap();
    assert!(deps.sources.iter().all(|s| s.name() != ClaudeMeetings));
    assert_eq!(deps.not_installed, vec![ClaudeMeetings]);
    assert_eq!(deps.warnings, vec!["claude_meetings: skipped; it needs a notes folder that is a git repository with a remote"]);
}

#[test]
fn claude_meetings_in_remote_repo_is_kept_without_warnings() {
    let h = harness("2026-11-01", 20, 6);
    let mut cfg = h.cfg.clone();
    cfg.sources.claude_meetings.enabled = true;
    cfg.sources.yogurt.enabled = false;
    let deps = deps_from_config(&cfg).unwrap();
    assert!(deps.sources.iter().any(|s| s.name() == ClaudeMeetings));
    assert!(deps.warnings.is_empty(), "{:?}", deps.warnings);
    assert!(deps.not_installed.is_empty());
}

#[tokio::test]
async fn deps_warnings_reach_the_report_without_errors_or_degrading() {
    let h = plain_harness();
    let mut deps = two_source_run("n").deps(&h);
    deps.not_installed = vec![ClaudeMeetings];
    deps.warnings = vec![
        "claude_meetings: skipped; it needs a notes folder that is a git repository with a remote"
            .into(),
    ];
    let rep = run(&h.cfg, deps, now(), 0).await.unwrap();
    assert_eq!(rep.warnings.len(), 1, "{:?}", rep.warnings);
    assert!(
        rep.warnings[0].starts_with("claude_meetings: skipped"),
        "{:?}",
        rep.warnings
    );
    assert!(rep.errors.is_empty() && !rep.degraded, "{rep:?}");
}

// ------------------------------------------------------------------ extraction modes

/// An extractor that must never run.
struct PanicExtractor;

impl Extractor for PanicExtractor {
    fn extract(&self, _: &BTreeMap<SourceName, String>, _: &Config) -> Result<Extraction, ExtractError> {
        panic!("the extractor must not be called");
    }
}

fn panicking_deps(r: Run, h: &H, mode: ExtractionMode, blocked: Option<String>) -> Deps {
    let mut d = r.deps(h);
    d.extractor = Arc::new(PanicExtractor);
    d.extraction = mode;
    d.extraction_blocked = blocked;
    d
}

#[tokio::test]
async fn off_mode_never_calls_the_extractor_and_finalizes() {
    let mut h = harness("2026-11-01", 20, 6);
    h.cfg.extraction.mode = ExtractionMode::Off;
    set_last_run(&h, t("2026-11-28T12:00:00-08:00"));
    let deps = panicking_deps(old_meeting_run(false), &h, ExtractionMode::Off, None);
    let rep = run(&h.cfg, deps, now(), 0).await.unwrap();
    assert_eq!(rep.written, 1, "{rep:?}");
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let e = load_state(&h.root).unwrap().index["evt9_20261129T180000Z"].clone();
    assert_eq!(e.status, "final");
    assert!(e.complete);
    let text = only_file(&h);
    assert!(!text.contains("## Action items"), "{text}");
}

#[tokio::test]
async fn off_then_on_with_unchanged_notes_keeps_lists() {
    let mut h = harness("2026-11-01", 20, 6);
    let r1 = two_source_run("granola notes one");
    let calls = r1.extractor.calls.clone();
    sync(&h, r1, now(), 0).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(only_file(&h).contains("Send the synthetic report"));

    h.cfg.extraction.mode = ExtractionMode::Off;
    let r2 = two_source_run("granola notes one");
    let deps = panicking_deps(r2, &h, ExtractionMode::Off, None);
    run(&h.cfg, deps, now() + Duration::hours(1), 0).await.unwrap();
    assert!(only_file(&h).contains("Send the synthetic report"), "kept in off mode");

    h.cfg.extraction.mode = ExtractionMode::Claude;
    let mut r3 = two_source_run("granola notes one");
    r3.extractor.calls = calls.clone();
    sync(&h, r3, now() + Duration::hours(2), 0).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1, "unchanged notes: no re-extraction after off");
    assert!(only_file(&h).contains("Send the synthetic report"));
}

#[tokio::test]
async fn blocked_extraction_reports_once_and_does_not_finalize() {
    let h = harness("2026-11-01", 20, 6);
    set_last_run(&h, t("2026-11-28T12:00:00-08:00"));
    let msg = "extraction: no Anthropic API key stored; run `vaire auth anthropic`".to_string();
    let r = Run::new(vec![
        event("evt9_20261129T180000Z", "Old one", "2026-11-29T10:00:00-08:00"),
        event("evt8_20261129T200000Z", "Other", "2026-11-29T12:00:00-08:00"),
    ])
    .source(
        Gemini,
        vec![
            ok(cand(Gemini, "doc9", "Old one", "2026-11-29T10:00:00-08:00"), "old gemini notes"),
            ok(cand(Gemini, "doc8", "Other", "2026-11-29T12:00:00-08:00"), "other gemini notes"),
        ],
    );
    let deps = panicking_deps(r, &h, ExtractionMode::Api, Some(msg.clone()));
    let rep = run(&h.cfg, deps, now(), 0).await.unwrap();
    assert_eq!(rep.errors, vec![msg], "{rep:?}");
    assert!(!rep.degraded);
    let st = load_state(&h.root).unwrap();
    assert_eq!(st.index.len(), 2, "{:?}", st.index.keys().collect::<Vec<_>>());
    assert!(st.index.values().all(|e| e.status != "final" && !e.complete), "{:?}", st.index);
}

#[tokio::test]
async fn off_mode_with_changed_notes_keeps_ticks_and_hash() {
    let mut h = harness("2026-11-01", 20, 6);
    let r1 = two_source_run("granola notes one");
    let calls = r1.extractor.calls.clone();
    sync(&h, r1, now(), 0).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let hash1 = load_state(&h.root).unwrap().index["evt1_20261202T180000Z"].extraction_hash.clone();
    assert!(hash1.is_some());

    // The user ticks the item. The edit is old enough not to count as a live edit.
    let f = md_files(&h.root.join("meetings")).remove(0);
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains("- [ ] Send the synthetic report"), "{text}");
    std::fs::write(&f, text.replace("- [ ] Send the synthetic report", "- [x] Send the synthetic report")).unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs((now() - Duration::hours(1)).timestamp() as u64);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();

    h.cfg.extraction.mode = ExtractionMode::Off;
    let deps = panicking_deps(two_source_run("granola notes CHANGED"), &h, ExtractionMode::Off, None);
    let rep = run(&h.cfg, deps, now() + Duration::hours(1), 0).await.unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(rep.written, 1, "{rep:?}");

    let out = only_file(&h);
    assert!(out.contains("granola notes CHANGED"));
    assert!(out.contains("- [x] Send the synthetic report"), "tick kept:\n{out}");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no extraction in off mode");
    let hash2 = load_state(&h.root).unwrap().index["evt1_20261202T180000Z"].extraction_hash.clone();
    assert_eq!(hash2, hash1, "stored hash untouched");
}
