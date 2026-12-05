//! `vaire sync`: one run of the pipeline (spec "Run pipeline" steps 1-10).
//!
//! Lock, pull, window, calendar, sources, match, extract, write, commit and push, report.
//! The report and every message here are content-free: keys, counts, source names and
//! content-free error strings only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, SecondsFormat, TimeZone, Utc};
use chrono_tz::Tz;
use futures::future::join_all;
use serde::Serialize;
use serde_norway::Value;

use crate::calendar::{CalendarEvent, CalendarProvider};
use crate::config::{CalendarProviderKind, Config, ExtractionMode};
use crate::extract::{input_hash_from_digests, notes_digest, tidy_extraction, ClaudeCli, Extraction, Extractor};
use crate::git::{Git, PullOutcome, RepoKind};
use crate::markdown::existing::{parse_existing, parse_lists, ExistingFile};
use crate::markdown::render::{transcript_disposition, Disposition};
use crate::matching::{assemble_with_warnings, choose_transcript, Assembled};
use crate::model::{Attendee, Meeting, Signal, SourceName, SourceStatus};
use crate::sources::{Candidate, Fetched, Source, SourceError};
use crate::state::{compute_window, load_state, save_state, BackfillBefore, State};
use crate::writer::{locate_existing, precheck, write_meeting, Identity, WriteError, WriteOutcome, FORCE_FINAL_DAYS};

/// Fetches in flight per source. Granola's adapter has its own account-wide limit too.
const FETCH_CONCURRENCY: usize = 4;
/// Days listed per backfill step.
const BACKFILL_CHUNK_DAYS: i64 = 7;

/// Everything a run talks to. The CLI builds it with [`deps_from_config`]; tests use fakes.
pub struct Deps {
    pub sources: Vec<Box<dyn Source>>,
    pub calendar: Box<dyn CalendarProvider>,
    /// Runs on a blocking thread (`spawn_blocking`), hence `Arc` and `Send + Sync`.
    pub extractor: Arc<dyn Extractor + Send + Sync>,
    /// Pull, commit and push the notes repo.
    pub git: bool,
    /// Where the run lock lives (outside the notes repo, so it is never committed).
    pub state_dir: PathBuf,
    /// Enabled sources left out because their program is not installed (reported, not degraded).
    pub not_installed: Vec<SourceName>,
    /// Which extraction mode the run follows. `Off` never calls the extractor.
    pub extraction: ExtractionMode,
    /// Why extraction can't run this time (API mode without a usable key). When set, no meeting
    /// is extracted and the message is reported once per run.
    pub extraction_blocked: Option<String>,
    /// Setup warnings, copied into the report (for example a source left out).
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RunReport {
    pub written: usize,
    pub moved: usize,
    pub unchanged: usize,
    pub skipped_final: usize,
    pub skipped_live_edit: usize,
    /// Per-meeting and git problems.
    pub errors: Vec<String>,
    /// Matching warnings (key conflicts).
    pub warnings: Vec<String>,
    pub per_source: BTreeMap<SourceName, SourceStatus>,
    /// Why a source was unavailable this run.
    pub unavailable: BTreeMap<SourceName, String>,
    pub degraded: bool,
    /// The backfill cursor saved this run, if backfill ran.
    pub backfill_cursor: Option<NaiveDate>,
    pub commit: Option<String>,
    pub pushed: bool,
    /// The lock was held by another run; this one did nothing.
    pub another_run_active: bool,
}

/// `~/.local/state/vaire` (or `$XDG_STATE_HOME/vaire`); `%LOCALAPPDATA%\vaire` on Windows.
pub fn default_state_dir() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "windows") {
        var("LOCALAPPDATA").unwrap_or_else(std::env::temp_dir).join("vaire")
    } else {
        var("XDG_STATE_HOME")
            .or_else(|| var("HOME").map(|h| h.join(".local/state")))
            .unwrap_or_else(std::env::temp_dir)
            .join("vaire")
    }
}

/// The Claude Meetings inbox arrives through `git pull`, so it needs a notes folder that is a
/// repository (at its top level) with a remote.
pub fn claude_meetings_usable(root: &Path) -> bool {
    Git::new(root).kind() == RepoKind::Remote
}

/// The real sources, calendar and extractor, honouring `sources.<name>.enabled`.
/// Builds one source of each kind, so Granola's account-wide call limit holds for the run.
pub fn deps_from_config(cfg: &Config) -> Result<Deps> {
    use crate::auth::google::{default_client_file, KeyringAuth};
    use crate::sources::{claude_meetings::ClaudeMeetingsInbox, gemini::GeminiSource, granola::GranolaSource, yogurt};

    let needs_google = cfg.sources.gemini.enabled || cfg.calendar.provider == CalendarProviderKind::Google;
    let google = if needs_google {
        let file = cfg
            .google
            .client_file
            .clone()
            .or_else(default_client_file)
            .context("google.client_file is not set and there is no default location")?;
        Some(KeyringAuth::new(file))
    } else {
        None
    };

    let mut sources: Vec<Box<dyn Source>> = Vec::new();
    if cfg.sources.granola.enabled {
        sources.push(Box::new(GranolaSource::new(cfg.owner_name.clone(), cfg.owner_emails.clone())));
    }
    let mut not_installed = Vec::new();
    if cfg.sources.yogurt.enabled {
        // Not installed behaves like disabled (reported, not degraded); installed but failing
        // is Unavailable as usual.
        match yogurt_program(cfg) {
            Some(p) => sources.push(Box::new(yogurt::YogurtSource::new(p))),
            None => not_installed.push(SourceName::Yogurt),
        }
    }
    if cfg.sources.gemini.enabled {
        let auth = google.clone().expect("google auth built when gemini is enabled");
        sources.push(Box::new(GeminiSource::new(auth, cfg.timezone, &cfg.owner_name, &cfg.owner_emails)));
    }
    let mut warnings = Vec::new();
    if cfg.sources.claude_meetings.enabled {
        if claude_meetings_usable(&cfg.notes_repo_path) {
            sources.push(Box::new(ClaudeMeetingsInbox::new(&cfg.notes_repo_path)));
        } else {
            not_installed.push(SourceName::ClaudeMeetings);
            warnings.push(
                "claude_meetings: skipped; it needs a notes folder that is a git repository with a remote".to_string(),
            );
        }
    }

    let calendar: Box<dyn CalendarProvider> = match cfg.calendar.provider {
        CalendarProviderKind::Google => {
            let auth = google.expect("google auth built for the google calendar");
            Box::new(crate::calendar::google::GoogleCalendar::new(auth, cfg.timezone))
        }
        #[cfg(target_os = "macos")]
        CalendarProviderKind::Eventkit => Box::new(crate::calendar::eventkit::EventKitCalendar::new(cfg.timezone)),
        #[cfg(not(target_os = "macos"))]
        CalendarProviderKind::Eventkit => anyhow::bail!("calendar.provider = \"eventkit\" is only available on macOS"),
    };

    let mut extraction_blocked = None;
    let extractor: Arc<dyn Extractor + Send + Sync> = match cfg.extraction.mode {
        // `Off` keeps an extractor that is never called.
        ExtractionMode::Claude | ExtractionMode::Off => Arc::new(ClaudeCli { command: cfg.extraction.runner.clone() }),
        ExtractionMode::Api => match crate::auth::anthropic::get_key() {
            Ok(Some(key)) => Arc::new(crate::extract_api::AnthropicApi::new(key)),
            Ok(None) => {
                extraction_blocked =
                    Some("extraction: no Anthropic API key stored; run `vaire auth anthropic`".to_string());
                Arc::new(ClaudeCli { command: cfg.extraction.runner.clone() })
            }
            Err(_) => {
                // The underlying error text is never shown.
                extraction_blocked = Some("extraction: the credential store is unavailable".to_string());
                Arc::new(ClaudeCli { command: cfg.extraction.runner.clone() })
            }
        },
    };

    Ok(Deps {
        sources,
        calendar,
        extractor,
        git: true,
        state_dir: default_state_dir(),
        not_installed,
        extraction: cfg.extraction.mode,
        extraction_blocked,
        warnings,
    })
}

/// The `yogurt-mcp` helper when it is installed: the configured path, else the default
/// location, else `PATH`.
pub fn yogurt_program(cfg: &Config) -> Option<PathBuf> {
    use crate::sources::yogurt;
    match cfg.sources.yogurt.mcp_path.clone().or_else(yogurt::default_mcp_path) {
        Some(p) if p.is_file() => Some(p),
        Some(_) => None,
        None => on_path("yogurt-mcp"),
    }
}

/// A program on `PATH`, like `which`.
fn on_path(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(target_os = "windows") { format!("{name}.exe") } else { name.to_string() };
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&exe)).find(|p| p.is_file())
}

// ------------------------------------------------------------------ ranges

type Range = (DateTime<Utc>, DateTime<Utc>);

fn local_midnight(tz: Tz, d: NaiveDate) -> DateTime<Utc> {
    let naive = d.and_hms_opt(0, 0, 0).expect("midnight");
    tz.from_local_datetime(&naive)
        .earliest()
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&naive))
}

fn local_day(tz: Tz, t: DateTime<FixedOffset>) -> NaiveDate {
    t.with_timezone(&tz).date_naive()
}

fn merge_ranges(mut v: Vec<Range>) -> Vec<Range> {
    v.retain(|(a, b)| a < b);
    v.sort();
    let mut out: Vec<Range> = Vec::new();
    for (a, b) in v {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

// ------------------------------------------------------------------ gathering

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartState {
    Ok,
    Failed,
    Unavailable,
    Pending,
}

#[derive(Default)]
struct SourceTally {
    unavailable: Option<String>,
    fetch_ok: usize,
    fetch_failed: usize,
    /// Per-meeting fetch errors (content-free), reported unless the source turns out unavailable.
    failures: Vec<String>,
}

struct Run<'a> {
    cfg: &'a Config,
    deps: &'a Deps,
    /// The index as loaded, to recognise candidates that belong to final meetings.
    index: BTreeMap<String, crate::state::IndexEntry>,
    tally: BTreeMap<SourceName, SourceTally>,
    parts: BTreeMap<(SourceName, String), PartState>,
}

/// A placeholder for a candidate whose fetch gave no content: it still takes part in matching,
/// so its meeting knows that source was tried.
fn empty_fetched() -> Fetched {
    Fetched { notes: None, transcript: None, signals: Vec::new(), participants: Vec::new(), content_hash: String::new() }
}

impl<'a> Run<'a> {
    /// Any enabled source unavailable this run (so far).
    fn any_down(&self) -> bool {
        self.tally.values().any(|t| t.unavailable.is_some())
    }

    /// Matching drops a candidate whose first owner key (by end, then key) is final; such a
    /// candidate is never written, so it is not fetched (and can't hold the backfill cursor).
    fn pins_final(&self, c: &Candidate) -> bool {
        let mut owners: Vec<(&String, &crate::state::IndexEntry)> = self
            .index
            .iter()
            .filter(|(_, e)| e.source_ids.get(&c.source).is_some_and(|id| *id == c.id || c.other_ids.contains(id)))
            .collect();
        owners.sort_by(|a, b| a.1.end.cmp(&b.1.end).then(a.0.cmp(b.0)));
        owners.first().is_some_and(|(_, e)| e.status == "final")
    }

    fn source_down(&self, s: SourceName) -> bool {
        self.tally.get(&s).is_some_and(|t| t.unavailable.is_some())
    }

    /// Calendar first, then the calendar's Gemini doc IDs, then every source listed concurrently,
    /// then every candidate fetched. `Err` only when the calendar is unavailable.
    async fn gather(
        &mut self,
        ranges: &[Range],
        skip: &BTreeSet<(SourceName, String)>,
    ) -> Result<(Vec<CalendarEvent>, Vec<(Candidate, Fetched)>), String> {
        let mut events: BTreeMap<String, CalendarEvent> = BTreeMap::new();
        for (from, to) in ranges {
            let got = self.deps.calendar.events(*from, *to).await.map_err(|e| format!("calendar unavailable: {e}"))?;
            for e in got {
                events.insert(e.key.clone(), e);
            }
        }
        let docs: Vec<String> = events.values().flat_map(|e| e.gemini_doc_ids.iter().cloned()).collect::<BTreeSet<_>>().into_iter().collect();
        for s in &self.deps.sources {
            s.add_calendar_docs(&docs);
        }

        // List.
        let listings = join_all(self.deps.sources.iter().map(|s| {
            let down = self.source_down(s.name());
            async move {
                if down {
                    return Ok(Vec::new());
                }
                let mut all = Vec::new();
                for (from, to) in ranges {
                    all.extend(s.list(*from, *to).await?);
                }
                Ok::<_, SourceError>(all)
            }
        }))
        .await;
        let mut per_source: Vec<Vec<Candidate>> = Vec::new();
        for (s, listed) in self.deps.sources.iter().zip(listings) {
            let mut seen = BTreeSet::new();
            let cands = match listed {
                Ok(c) => c
                    .into_iter()
                    .filter(|c| !skip.contains(&(c.source, c.id.clone())) && !self.pins_final(c) && seen.insert(c.id.clone()))
                    .collect(),
                Err(e) => {
                    self.mark_down(s.name(), &e);
                    Vec::new()
                }
            };
            per_source.push(cands);
        }

        // Fetch: sources concurrently, a few at a time within a source. An Unavailable fetch
        // stops that source for the rest of the run.
        let fetches = join_all(self.deps.sources.iter().zip(per_source).map(|(s, cands)| {
            let down = self.source_down(s.name());
            async move {
                let mut out: Vec<(Candidate, Result<Fetched, SourceError>)> = Vec::new();
                let mut stopped: Option<String> = down.then(|| "unavailable".to_string());
                for chunk in cands.chunks(FETCH_CONCURRENCY) {
                    if stopped.is_some() {
                        out.extend(chunk.iter().map(|c| (c.clone(), Err(SourceError::Unavailable(String::new())))));
                        continue;
                    }
                    let got = join_all(chunk.iter().map(|c| s.fetch(c))).await;
                    for (c, r) in chunk.iter().zip(got) {
                        if let Err(SourceError::Unavailable(m)) = &r {
                            stopped.get_or_insert_with(|| m.clone());
                        }
                        out.push((c.clone(), r));
                    }
                }
                (s.name(), out, stopped.filter(|_| !down))
            }
        }))
        .await;

        let mut found = Vec::new();
        for (name, results, stopped) in fetches {
            if let Some(m) = stopped {
                self.mark_down(name, &SourceError::Unavailable(m));
            }
            for (c, r) in results {
                let key = (c.source, c.id.clone());
                let state = match r {
                    Ok(f) => {
                        self.tally.entry(name).or_default().fetch_ok += 1;
                        self.parts.insert(key, PartState::Ok);
                        found.push((c, f));
                        continue;
                    }
                    Err(SourceError::Pending) => PartState::Pending,
                    Err(SourceError::Failed(m)) => {
                        let t = self.tally.entry(name).or_default();
                        t.fetch_failed += 1;
                        t.failures.push(format!("{} fetch failed for {}: {m}", name.as_str(), c.id));
                        PartState::Failed
                    }
                    Err(SourceError::Unavailable(_)) => PartState::Unavailable,
                };
                self.parts.insert(key, state);
                found.push((c, empty_fetched()));
            }
        }
        Ok((events.into_values().collect(), found))
    }

    fn mark_down(&mut self, s: SourceName, e: &SourceError) {
        let t = self.tally.entry(s).or_default();
        if t.unavailable.is_none() {
            t.unavailable = Some(e.to_string());
        }
    }

    /// Carry-over 2: a source whose every fetch failed is unavailable for the run.
    fn settle(&mut self) {
        for t in self.tally.values_mut() {
            if t.unavailable.is_none() && t.fetch_failed > 0 && t.fetch_ok == 0 {
                t.unavailable = Some("every fetch failed".into());
            }
        }
    }
}

// ------------------------------------------------------------------ building a meeting

fn is_owner_email(cfg: &Config, email: Option<&str>) -> bool {
    email.is_some_and(|e| cfg.owner_emails.iter().any(|o| o.eq_ignore_ascii_case(e.trim())))
}

fn signal_from(s: &str) -> Option<Signal> {
    Some(match s {
        "granola_captured_by_me" => Signal::GranolaCapturedByMe,
        "spoke_in_transcript" => Signal::SpokeInTranscript,
        "claude_meetings_attended" => Signal::ClaudeMeetingsAttended,
        "gemini_attendee" => Signal::GeminiAttendee,
        "shared_not_listed" => Signal::SharedNotListed,
        _ => return None,
    })
}

fn str_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

fn person_of(v: &Value) -> Option<Attendee> {
    let m = v.as_mapping()?;
    Some(Attendee { name: str_of(m.get("name")), email: str_of(m.get("email")), response: str_of(m.get("response")) })
}

fn push_unique(list: &mut Vec<Attendee>, a: &Attendee) {
    let same = |b: &Attendee| match (&a.email, &b.email) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => a.name.is_some() && a.name == b.name,
    };
    if !list.iter().any(same) {
        list.push(a.clone());
    }
}

/// Meeting fields from the existing file's front matter, for an open meeting with no event
/// and no part this run (every section is kept).
struct Head {
    title: String,
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
    organizer: Option<Attendee>,
    attendees: Vec<Attendee>,
    meeting_link: Option<String>,
    calendar_event_id: Option<String>,
    unscheduled: bool,
    owner_invited: bool,
    owner_response: Option<String>,
}

fn head_from_front(ex: &ExistingFile) -> Option<Head> {
    let f = &ex.front;
    let time = |k: &str| str_of(f.get(k)).and_then(|s| DateTime::parse_from_rfc3339(&s).ok());
    let start = time("start")?;
    Some(Head {
        title: str_of(f.get("title")).unwrap_or_default(),
        start,
        end: time("end").unwrap_or(start),
        organizer: f.get("organizer").and_then(person_of),
        attendees: f.get("attendees").and_then(Value::as_sequence).map(|s| s.iter().filter_map(person_of).collect()).unwrap_or_default(),
        meeting_link: str_of(f.get("meeting_link")),
        calendar_event_id: str_of(f.get("calendar_event_id")),
        unscheduled: f.get("unscheduled").and_then(Value::as_bool).unwrap_or(true),
        owner_invited: f.get("owner_invited").or_else(|| f.get("kevin_invited")).and_then(Value::as_bool).unwrap_or(false),
        owner_response: str_of(f.get("owner_response").or_else(|| f.get("kevin_response"))).filter(|r| r != "none"),
    })
}

struct Built {
    meeting: Meeting,
    /// Every enabled source answered this run, none of the meeting's fetches failed, and the
    /// meeting was not rebuilt from its file alone.
    sources_complete: bool,
    existing_path: Option<PathBuf>,
    existing_text: Option<String>,
    prior_hash: Option<String>,
    /// Per-source digests of the notes as fetched, for kept sections the index's.
    digests: BTreeMap<SourceName, String>,
}

enum Skip {
    /// In progress or pending: picked up on a later run.
    Later,
    /// Nothing to write.
    Nothing,
    Error(String),
}

fn build(run: &Run, state: &State, a: &Assembled, now: DateTime<FixedOffset>) -> Result<Built, Skip> {
    let cfg = run.cfg;
    let key = a.key.as_str();
    let entry = state.index.get(key);

    // Split parts by how their fetch went.
    let mut ok_parts: BTreeMap<SourceName, (Candidate, Fetched)> = BTreeMap::new();
    let mut failed: BTreeSet<SourceName> = BTreeSet::new();
    for (s, (c, f)) in &a.parts {
        match run.parts.get(&(*s, c.id.clone())).copied().unwrap_or(PartState::Ok) {
            PartState::Ok => {
                ok_parts.insert(*s, (c.clone(), f.clone()));
            }
            PartState::Pending => return Err(Skip::Later),
            PartState::Failed | PartState::Unavailable => {
                failed.insert(*s);
            }
        }
    }
    let down = |s: SourceName| failed.contains(&s) || run.source_down(s);

    // The existing file of an open meeting.
    let mut ident = Identity::default();
    for (c, _) in a.parts.values() {
        ident.ids.insert(c.id.clone());
        ident.links.extend(c.link.clone());
    }
    if let Some(e) = entry {
        ident.ids.extend(e.source_ids.values().cloned());
    }
    let existing_path = entry.filter(|e| e.status == "open").and_then(|_| locate_existing(&cfg.notes_repo_path, cfg, state, key, &ident));
    let existing_text = match &existing_path {
        Some(p) => Some(std::fs::read_to_string(p).map_err(|e| Skip::Error(format!("{key}: existing file unreadable ({:?})", e.kind())))?),
        None => None,
    };
    let existing = existing_text.as_deref().map(parse_existing);
    if existing.as_ref().is_some_and(|e| e.malformed) {
        return Err(Skip::Error(format!("{key}: existing file has an unclosed section marker; not rewritten")));
    }
    let ex = existing.as_ref();

    // Who, when, what.
    let head = match &a.event {
        Some(e) => Head {
            title: e.title.clone(),
            start: e.start,
            end: e.end,
            organizer: e.organizer.clone(),
            attendees: e.attendees.clone(),
            meeting_link: e.meeting_link.clone(),
            calendar_event_id: Some(e.key.clone()),
            unscheduled: false,
            owner_invited: is_owner_email(cfg, e.organizer.as_ref().and_then(|o| o.email.as_deref()))
                || e.attendees.iter().any(|x| is_owner_email(cfg, x.email.as_deref())),
            owner_response: e.self_response.clone(),
        },
        None if !a.parts.is_empty() => {
            let mut attendees = Vec::new();
            for (c, _) in a.parts.values() {
                for x in &c.attendees {
                    push_unique(&mut attendees, x);
                }
            }
            Head {
                title: a.title(),
                start: a.start(),
                end: a.end(),
                organizer: None,
                owner_invited: attendees.iter().any(|x| is_owner_email(cfg, x.email.as_deref())),
                attendees,
                meeting_link: None,
                calendar_event_id: None,
                unscheduled: true,
                owner_response: None,
            }
        }
        None => match ex.and_then(head_from_front) {
            Some(h) => h,
            None => return Err(Skip::Nothing),
        },
    };
    if head.end > now {
        return Err(Skip::Later);
    }

    // Notes: fresh, explicitly none, or kept.
    let mut notes = BTreeMap::new();
    let mut source_status = BTreeMap::new();
    for (s, (_, f)) in &ok_parts {
        match &f.notes {
            Some(n) => {
                notes.insert(*s, n.clone());
                source_status.insert(*s, SourceStatus::Ok);
            }
            None => {
                source_status.insert(*s, SourceStatus::NoNotes);
            }
        }
    }
    let mut keep_notes = BTreeSet::new();
    if let Some(ex) = ex {
        for s in ex.notes.keys() {
            if !ok_parts.contains_key(s) {
                keep_notes.insert(*s);
            }
        }
    }
    let mut uses: BTreeSet<SourceName> = a.parts.keys().copied().chain(keep_notes.iter().copied()).collect();
    uses.extend(entry.map(|e| e.source_ids.keys().copied().collect::<Vec<_>>()).unwrap_or_default());
    // Every source that is down (for this meeting or the whole run) shows as unavailable,
    // whether or not the meeting has had notes from it.
    let all_down = uses.iter().copied().chain(run.tally.keys().copied()).filter(|&s| down(s));
    for s in all_down.collect::<Vec<_>>() {
        if !ok_parts.contains_key(&s) {
            source_status.insert(s, SourceStatus::Unavailable);
        }
    }

    // Transcript: fresh, or kept when its source didn't answer or the fresh one is worse.
    let fresh = choose_transcript(&ok_parts);
    let keep_transcript = match ex.and_then(|e| e.transcript.as_ref().map(|t| (t.0, e.transcript_mode.as_deref()))) {
        None => false,
        Some((old, mode)) => match &fresh {
            None => !ok_parts.contains_key(&old),
            Some(t) => {
                let downgrade = mode == Some("verbatim") && transcript_disposition(Some(t)) != Disposition::Verbatim;
                downgrade || (t.source > old && !ok_parts.contains_key(&old))
            }
        },
    };
    let transcript = if keep_transcript { None } else { fresh };

    // Identity: kept sources' IDs and links stay.
    let mut source_ids = entry.map(|e| e.source_ids.clone()).unwrap_or_default();
    let mut source_links = BTreeMap::new();
    for (s, (c, _)) in &a.parts {
        source_ids.insert(*s, c.id.clone());
        source_links.insert(*s, c.link.clone());
    }
    if let Some(ex) = ex {
        for s in &keep_notes {
            if !source_links.contains_key(s) {
                let old = ex.front.get("source_links").and_then(|m| m.get(s.as_str())).and_then(Value::as_str).map(str::to_string);
                source_links.insert(*s, old);
            }
        }
    }

    // Signals: fresh parts', plus kept sources' from the file's evidence.
    let mut signals: Vec<Signal> = Vec::new();
    for (_, f) in ok_parts.values() {
        signals.extend(f.signals.iter().copied());
    }
    if ok_parts.contains_key(&SourceName::Granola) {
        signals.extend(a.extra_signals.iter().copied());
    }
    if let Some(ex) = ex {
        let evidence = ex.front.get("attendance_evidence").and_then(Value::as_sequence).cloned().unwrap_or_default();
        for sig in evidence.iter().filter_map(Value::as_str).filter_map(signal_from) {
            let kept = |s: SourceName| keep_notes.contains(&s);
            let applies = match sig {
                Signal::GranolaCapturedByMe | Signal::SharedNotListed => kept(SourceName::Granola),
                Signal::ClaudeMeetingsAttended => kept(SourceName::ClaudeMeetings),
                Signal::GeminiAttendee => kept(SourceName::Gemini),
                Signal::SpokeInTranscript => keep_transcript || kept(SourceName::Granola) || kept(SourceName::Yogurt),
            };
            if applies {
                signals.push(sig);
            }
        }
    }
    let mut seen = BTreeSet::new();
    signals.retain(|s| seen.insert(s.as_str()));

    let mut participants = Vec::new();
    for (c, f) in ok_parts.values() {
        for p in f.participants.iter().chain(c.attendees.iter()) {
            push_unique(&mut participants, p);
        }
    }

    let from_file_only = a.event.is_none() && a.parts.is_empty();
    let sources_complete = !run.any_down() && failed.is_empty() && !uses.iter().any(|&s| down(s)) && !from_file_only;
    let mut digests: BTreeMap<SourceName, String> = notes.iter().map(|(s, t)| (*s, notes_digest(t))).collect();
    for s in &keep_notes {
        let d = entry
            .and_then(|e| e.notes_hashes.get(s).cloned())
            .or_else(|| ex.and_then(|ex| ex.notes.get(s)).map(|t| notes_digest(t)));
        if let Some(d) = d {
            digests.insert(*s, d);
        }
    }
    let meeting = Meeting {
        key: key.to_string(),
        title: head.title,
        start: head.start,
        end: head.end,
        organizer: head.organizer,
        attendees: head.attendees,
        participants,
        meeting_link: head.meeting_link,
        calendar_event_id: head.calendar_event_id,
        unscheduled: head.unscheduled,
        owner_invited: head.owner_invited,
        owner_response: head.owner_response,
        signals,
        source_ids,
        source_links,
        source_status,
        notes,
        transcript,
        action_items: Vec::new(),
        decisions: Vec::new(),
        deadlines: Vec::new(),
        keep_notes,
        keep_transcript,
    };
    Ok(Built {
        meeting,
        sources_complete,
        existing_path,
        existing_text,
        prior_hash: entry.and_then(|e| e.extraction_hash.clone()),
        digests,
    })
}

/// Extraction runs only when the notes changed; otherwise (and on failure) the lists come
/// back from the existing file. The hash is over per-source digests of the notes as fetched,
/// so a section switching between fresh and kept does not re-extract. The extractor runs on a
/// blocking thread. Returns whether it succeeded and the hash to record.
async fn extract(run: &Run<'_>, b: &mut Built, errors: &mut Vec<String>) -> (bool, Option<String>) {
    let m = &mut b.meeting;
    let mut inputs = m.notes.clone();
    let existing = b.existing_text.as_deref().map(parse_existing);
    if let Some(ex) = &existing {
        for s in &m.keep_notes {
            if let Some(t) = ex.notes.get(s) {
                inputs.insert(*s, t.clone());
            }
        }
    }
    let hash = input_hash_from_digests(&b.digests, &run.cfg.extraction.model);
    let previous = || {
        let p = b.existing_text.as_deref().map(parse_lists).unwrap_or_default();
        Extraction { action_items: p.action_items, decisions: p.decisions, deadlines: p.deadlines }
    };
    let (ok, lists, new_hash) = if run.deps.extraction == ExtractionMode::Off {
        // Nothing to extract; the lists and the stored hash stay as they are, and the meeting
        // counts as extracted so it still finalizes on schedule.
        (true, previous(), None)
    } else if b.existing_text.is_some() && b.prior_hash.as_deref() == Some(hash.as_str()) {
        (true, previous(), None)
    } else if inputs.values().all(|t| t.trim().is_empty()) {
        (true, Extraction::default(), Some(hash))
    } else if run.deps.extraction_blocked.is_some() {
        // The run reports the reason once; the meeting is not extracted, so it can't finalize.
        (false, previous(), None)
    } else {
        let extractor = run.deps.extractor.clone();
        let cfg = run.cfg.clone();
        let got = tokio::task::spawn_blocking(move || extractor.extract(&inputs, &cfg).map_err(|e| e.to_string())).await;
        match got {
            Ok(Ok(mut x)) => {
                tidy_extraction(&mut x);
                (true, x, Some(hash))
            }
            Ok(Err(e)) => {
                errors.push(format!("{}: extraction failed: {e}", m.key));
                (false, previous(), None)
            }
            Err(_) => {
                errors.push(format!("{}: extraction failed: the extraction task panicked", m.key));
                (false, previous(), None)
            }
        }
    };
    m.action_items = lists.action_items;
    m.decisions = lists.decisions;
    m.deadlines = lists.deadlines;
    (ok, new_hash)
}

fn write_error(key: &str, e: WriteError) -> String {
    match e {
        WriteError::Render(r) => r.to_string(),
        WriteError::Io { source, .. } => format!("{key}: write failed ({:?})", source.kind()),
    }
}

// ------------------------------------------------------------------ the run

fn iso(t: DateTime<FixedOffset>) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, false)
}

/// One sync run. `Err` only for fatal problems (lock I/O, unreadable state, state write).
pub async fn run(cfg: &Config, deps: Deps, now: DateTime<FixedOffset>, backfill_batches: u32) -> Result<RunReport> {
    let mut report = RunReport::default();

    // 1. Lock. A held lock means another run: exit quietly. A stale file is just a file.
    std::fs::create_dir_all(&deps.state_dir).with_context(|| format!("cannot create {}", deps.state_dir.display()))?;
    let lock_path = deps.state_dir.join("vaire.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("cannot open {}", lock_path.display()))?;
    let mut lock = fd_lock::RwLock::new(file);
    let _guard = match lock.try_write() {
        Ok(g) => g,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
            eprintln!("another run active");
            report.another_run_active = true;
            return Ok(report);
        }
        Err(e) => return Err(e).with_context(|| format!("cannot lock {}", lock_path.display())),
    };

    // Only the lock holder writes the marker, so the menu never shows a skipped run as syncing.
    let _running = crate::status::mark_running(&deps.state_dir, now)?;

    // Reported once per run, not per meeting. Not a degraded run.
    if let Some(msg) = &deps.extraction_blocked {
        report.errors.push(msg.clone());
    }

    let root = cfg.notes_repo_path.clone();
    report.warnings.extend(deps.warnings.iter().cloned());
    let mut git = deps.git.then(|| Git::new(&root));
    // Worked out once per run. A plain folder (or one nested in an unrelated repo) gets no git at
    // all; a repo without a remote commits only. A skipped pull counts as a good one.
    let kind = git.as_ref().map(|g| g.kind());
    if kind == Some(RepoKind::NotRepo) {
        git = None;
    }

    // 2. Pull. A busy repo, or a pull that left something to resolve, means no git this run
    // (files are still written).
    let mut pulled = true;
    if let Some(g) = git.as_ref().filter(|_| kind == Some(RepoKind::Remote)) {
        match g.pull() {
            PullOutcome::Ok => {}
            PullOutcome::Failed(e) => {
                report.errors.push(e);
                pulled = false;
            }
            PullOutcome::Blocked(e) => {
                report.errors.push(e);
                pulled = false;
                git = None;
            }
        }
    }
    // The Claude Meetings inbox arrives through the pull. Without it, files the cloud exporter
    // pushed are missing locally, so neither the window nor the backfill cursor may move past
    // them: the run is degraded and the days are redone once a pull succeeds.
    let inbox_stale = !pulled && deps.sources.iter().any(|s| s.name() == SourceName::ClaudeMeetings);
    if inbox_stale {
        report.degraded = true;
    }

    // 3. Window.
    let mut state = load_state(&root)?;
    let window = compute_window(&state, cfg, now);
    let tz = cfg.timezone;
    let now_utc = now.with_timezone(&Utc);
    let mut ranges = vec![(window.since.with_timezone(&Utc), now_utc)];
    for o in &window.open {
        let d = local_day(tz, o.end);
        let from = local_midnight(tz, d - Duration::days(1));
        let to = local_midnight(tz, d + Duration::days(2)).min(now_utc);
        ranges.push((from, to));
    }
    let ranges = merge_ranges(ranges);

    let mut r = Run { cfg, deps: &deps, index: state.index.clone(), tally: BTreeMap::new(), parts: BTreeMap::new() };
    for s in &deps.sources {
        r.tally.entry(s.name()).or_default();
    }

    // 4-6. Calendar, sources, match: recent and open spans.
    let (events, found) = match r.gather(&ranges, &BTreeSet::new()).await {
        Ok(x) => x,
        Err(e) => {
            // Without the calendar every meeting would get the wrong key: write nothing.
            report.errors.push(e);
            report.degraded = true;
            r.settle();
            fill_sources(&mut report, &r);
            return Ok(report);
        }
    };
    let phase_a: BTreeSet<(SourceName, String)> = found.iter().map(|(c, _)| (c.source, c.id.clone())).collect();
    let (mut meetings, warnings) = assemble_with_warnings(&events, found, &state, cfg);
    report.warnings.extend(warnings);
    let mut keys: BTreeSet<String> = meetings.iter().map(|m| m.key.clone()).collect();

    // Backfill: newest first, whole days, until the batches are full or backfill_start is reached.
    let mut cursor: Option<NaiveDate> = None;
    if let (Some(b), true) = (window.backfill, backfill_batches > 0) {
        let limit = b.limit as usize * backfill_batches as usize;
        let (mut hi, mut hi_at) = match b.before {
            BackfillBefore::Instant(t) => (local_day(tz, t), Some(t.with_timezone(&Utc))),
            BackfillBefore::Day(d) => (d - Duration::days(1), None),
        };
        let mut count = 0usize;
        loop {
            if hi < b.after {
                cursor = Some(b.after); // exhausted
                break;
            }
            let lo = (hi - Duration::days(BACKFILL_CHUNK_DAYS - 1)).max(b.after);
            let range = (local_midnight(tz, lo), hi_at.unwrap_or_else(|| local_midnight(tz, hi + Duration::days(1))));
            let (events, found) = match r.gather(&[range], &phase_a).await {
                Ok(x) => x,
                Err(e) => {
                    report.errors.push(e);
                    report.degraded = true;
                    break;
                }
            };
            // Days with a fetch that didn't succeed are redone next run.
            let bad_days: BTreeSet<NaiveDate> = found
                .iter()
                .filter(|(c, _)| r.parts.get(&(c.source, c.id.clone())).is_some_and(|p| *p != PartState::Ok))
                .map(|(c, _)| local_day(tz, c.start))
                .collect();
            let tainted = |d: NaiveDate| inbox_stale || r.any_down() || bad_days.contains(&d);
            let (assembled, warnings) = assemble_with_warnings(&events, found, &state, cfg);
            report.warnings.extend(warnings);
            let mut by_day: BTreeMap<NaiveDate, Vec<Assembled>> = BTreeMap::new();
            for a in assembled {
                if keys.contains(&a.key) {
                    continue;
                }
                let start = match &a.event {
                    Some(e) => e.start,
                    None if !a.parts.is_empty() => a.start(),
                    None => continue,
                };
                by_day.entry(local_day(tz, start)).or_default().push(a);
            }
            let mut d = hi;
            let mut full = false;
            while d >= lo {
                for a in by_day.remove(&d).unwrap_or_default() {
                    keys.insert(a.key.clone());
                    meetings.push(a);
                    count += 1;
                }
                if tainted(d) {
                    // Never past a day that wasn't fully fetched: it is redone next run.
                    cursor = Some(d + Duration::days(1));
                    full = true;
                    break;
                }
                if count >= limit {
                    cursor = Some(d);
                    full = true;
                    break;
                }
                d -= Duration::days(1);
            }
            if full {
                break;
            }
            hi = lo - Duration::days(1);
            hi_at = None;
        }
    }

    r.settle();
    fill_sources(&mut report, &r);
    for t in r.tally.values() {
        if t.unavailable.is_none() {
            report.errors.extend(t.failures.iter().cloned());
        }
    }

    // Open meetings no source or event brought back: re-render from their files, every
    // section kept, so they still move toward final.
    // An entry whose file is gone is dropped once it is past the force-final age.
    for o in &window.open {
        if !keys.contains(&o.key) {
            keys.insert(o.key.clone());
            let ident = Identity { links: BTreeSet::new(), ids: o.source_ids.values().cloned().collect() };
            if locate_existing(&root, cfg, &state, &o.key, &ident).is_none() && now - o.end >= Duration::days(FORCE_FINAL_DAYS) {
                state.index.remove(&o.key);
                report.warnings.push(format!("{}: open meeting's file is missing; dropped from the index", o.key));
                continue;
            }
            meetings.push(Assembled { key: o.key.clone(), event: None, parts: BTreeMap::new(), extra_signals: Vec::new() });
        }
    }

    // 7-8. Extract and write.
    for a in &meetings {
        let mut b = match build(&r, &state, a, now) {
            Ok(b) => b,
            Err(Skip::Later) | Err(Skip::Nothing) => continue,
            Err(Skip::Error(e)) => {
                report.errors.push(e);
                continue;
            }
        };
        // No LLM call for a meeting that won't be written.
        if let Some(p) = &b.existing_path {
            let status = b.existing_text.as_deref().map(parse_existing).map(|e| e.status).unwrap_or_default();
            match precheck(p, &status, state.index.get(&b.meeting.key), now) {
                Some(WriteOutcome::SkippedFinal) => {
                    report.skipped_final += 1;
                    continue;
                }
                Some(_) => {
                    report.skipped_live_edit += 1;
                    continue;
                }
                None => {}
            }
        }
        let (extracted, new_hash) = extract(&r, &mut b, &mut report.errors).await;
        let complete = b.sources_complete && extracted;
        match write_meeting(&root, cfg, &mut state, &b.meeting, complete, now) {
            Ok(outcome) => {
                match outcome {
                    WriteOutcome::Written { moved: true, .. } => report.moved += 1,
                    WriteOutcome::Written { moved: false, .. } => report.written += 1,
                    WriteOutcome::Unchanged => report.unchanged += 1,
                    WriteOutcome::SkippedFinal => report.skipped_final += 1,
                    WriteOutcome::SkippedLiveEdit => report.skipped_live_edit += 1,
                }
                let wrote = !matches!(outcome, WriteOutcome::SkippedFinal | WriteOutcome::SkippedLiveEdit);
                if let (true, Some(e)) = (wrote, state.index.get_mut(&b.meeting.key)) {
                    if let Some(h) = new_hash {
                        e.extraction_hash = Some(h);
                    }
                    e.notes_hashes = b.digests.clone();
                }
            }
            Err(e) => report.errors.push(write_error(&b.meeting.key, e)),
        }
    }

    // State.
    if cursor.is_some() {
        state.backfill_cursor = cursor;
        report.backfill_cursor = cursor;
    }
    if !report.degraded {
        state.last_successful_run = Some(now);
    }
    for (s, st) in &report.per_source {
        if *st == SourceStatus::Ok {
            state.source_last_ok.insert(*s, now);
        }
    }
    save_state(&root, &state)?;

    // 9. Commit and push the owned paths.
    if let Some(g) = &git {
        let message = format!("vaire: {} written, {} moved ({})", report.written, report.moved, iso(now));
        let published = g.publish(
            &[cfg.notes_folder.as_str(), ".vaire", "inbox"],
            &message,
            kind == Some(RepoKind::Remote),
        );
        report.commit = published.commit;
        report.pushed = published.pushed;
        report.errors.extend(published.errors);
    }
    Ok(report)
}

fn fill_sources(report: &mut RunReport, r: &Run) {
    let warned: BTreeSet<SourceName> = r
        .deps
        .not_installed
        .iter()
        .copied()
        .filter(|s| {
            r.deps
                .warnings
                .iter()
                .any(|w| w.starts_with(&format!("{}:", s.as_str())))
        })
        .collect();
    for s in &r.deps.not_installed {
        report.per_source.insert(*s, SourceStatus::NotInstalled);
        // A setup warning for the source already says why it was left out.
        if warned.contains(s) {
            continue;
        }
        let w = format!("{} enabled but not installed; skipped", s.as_str());
        if !report.warnings.contains(&w) {
            report.warnings.push(w);
        }
    }
    for (s, t) in &r.tally {
        match &t.unavailable {
            Some(why) => {
                report.per_source.insert(*s, SourceStatus::Unavailable);
                report.unavailable.insert(*s, why.clone());
                report.degraded = true;
            }
            None => {
                report.per_source.insert(*s, SourceStatus::Ok);
            }
        }
    }
}

/// Used by the CLI: the notes root must exist before a run.
pub fn check_notes_root(cfg: &Config) -> Result<()> {
    let p: &Path = &cfg.notes_repo_path;
    anyhow::ensure!(p.is_dir(), "notes_repo_path {} is not a directory", p.display());
    Ok(())
}

#[cfg(test)]
mod head_tests {
    use super::*;

    fn head(front: &str) -> Head {
        let text = format!("---\ntitle: T\nstart: 2026-12-02T10:00:00-08:00\n{front}---\n\nbody\n");
        head_from_front(&parse_existing(&text)).unwrap()
    }

    #[test]
    fn reads_the_owner_keys() {
        let h = head("owner_invited: true\nowner_response: accepted\n");
        assert!(h.owner_invited);
        assert_eq!(h.owner_response.as_deref(), Some("accepted"));
    }

    #[test]
    fn falls_back_to_the_legacy_kevin_keys() {
        let h = head("kevin_invited: true\nkevin_response: declined\n");
        assert!(h.owner_invited);
        assert_eq!(h.owner_response.as_deref(), Some("declined"));
    }

    #[test]
    fn new_keys_win_over_legacy_keys() {
        let h = head("owner_invited: false\nowner_response: tentative\nkevin_invited: true\nkevin_response: declined\n");
        assert!(!h.owner_invited);
        assert_eq!(h.owner_response.as_deref(), Some("tentative"));
    }
}
