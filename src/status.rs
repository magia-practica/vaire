//! Status files in the state dir for the menu-bar app: `last-run.json` (the latest real run's
//! result) and `running.json` (present while a run holds the lock). Counts, keys and source
//! names only: no titles, content or error text.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, FixedOffset};
use serde::{Deserialize, Serialize};

use crate::model::{SourceName, SourceStatus};
use crate::schedule::InstalledSchedule;
use crate::sync::RunReport;

pub const LAST_RUN_FILE: &str = "last-run.json";
pub const RUNNING_FILE: &str = "running.json";
pub const RUNNING_STALE_HOURS: i64 = 2;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Degraded,
    Failed,
    SkippedLocked,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LastRun {
    pub started_at: DateTime<FixedOffset>,
    pub finished_at: DateTime<FixedOffset>,
    pub outcome: Outcome,
    #[serde(default)]
    pub written: usize,
    #[serde(default)]
    pub moved: usize,
    #[serde(default)]
    pub unchanged: usize,
    #[serde(default)]
    pub skipped_final: usize,
    #[serde(default)]
    pub skipped_live_edit: usize,
    #[serde(default)]
    pub errors: usize,
    #[serde(default)]
    pub warnings: usize,
    #[serde(default)]
    pub per_source: BTreeMap<String, String>,
    #[serde(default)]
    pub conditions: Vec<String>,
}

fn snake<T: Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

pub fn from_report(r: &RunReport, started: DateTime<FixedOffset>, finished: DateTime<FixedOffset>) -> LastRun {
    let outcome = if r.another_run_active {
        Outcome::SkippedLocked
    } else if r.degraded || !r.errors.is_empty() {
        Outcome::Degraded
    } else {
        Outcome::Ok
    };
    let per_source = r
        .per_source
        .iter()
        .map(|(n, s): (&SourceName, &SourceStatus)| (snake(n), snake(s)))
        .collect();
    LastRun {
        started_at: started,
        finished_at: finished,
        outcome,
        written: r.written,
        moved: r.moved,
        unchanged: r.unchanged,
        skipped_final: r.skipped_final,
        skipped_live_edit: r.skipped_live_edit,
        errors: r.errors.len(),
        warnings: r.warnings.len(),
        per_source,
        conditions: crate::notify::conditions_in_report(r).iter().map(|c| c.key().to_string()).collect(),
    }
}

/// The error text is used only to find conditions; it is not stored.
pub fn from_fatal(error_text: &str, started: DateTime<FixedOffset>, finished: DateTime<FixedOffset>) -> LastRun {
    LastRun {
        started_at: started,
        finished_at: finished,
        outcome: Outcome::Failed,
        written: 0,
        moved: 0,
        unchanged: 0,
        skipped_final: 0,
        skipped_live_edit: 0,
        errors: 0,
        warnings: 0,
        per_source: BTreeMap::new(),
        conditions: crate::notify::fatal_conditions(error_text).iter().map(|c| c.key().to_string()).collect(),
    }
}

fn write_atomic(state_dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(state_dir).with_context(|| format!("cannot create {}", state_dir.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(state_dir).context("cannot create a temp file in the state dir")?;
    std::io::Write::write_all(&mut tmp, bytes).context("cannot write the status file")?;
    tmp.persist(state_dir.join(name)).map_err(|e| e.error).with_context(|| format!("cannot write {name}"))?;
    Ok(())
}

/// A `SkippedLocked` result is not written: it would hide the real run's result.
pub fn write_last_run(state_dir: &Path, run: &LastRun) -> Result<()> {
    if run.outcome == Outcome::SkippedLocked {
        return Ok(());
    }
    write_atomic(state_dir, LAST_RUN_FILE, &serde_json::to_vec_pretty(run)?)
}

pub fn read_last_run(state_dir: &Path) -> Option<LastRun> {
    serde_json::from_str(&std::fs::read_to_string(state_dir.join(LAST_RUN_FILE)).ok()?).ok()
}

/// Removes `running.json` when dropped.
#[derive(Debug)]
pub struct RunningGuard {
    path: PathBuf,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Serialize, Deserialize)]
struct Running {
    started_at: DateTime<FixedOffset>,
}

pub fn mark_running(state_dir: &Path, now: DateTime<FixedOffset>) -> Result<RunningGuard> {
    write_atomic(state_dir, RUNNING_FILE, &serde_json::to_vec(&Running { started_at: now })?)?;
    Ok(RunningGuard { path: state_dir.join(RUNNING_FILE) })
}

pub fn running_since(state_dir: &Path, now: DateTime<FixedOffset>) -> Option<DateTime<FixedOffset>> {
    let r: Running = serde_json::from_str(&std::fs::read_to_string(state_dir.join(RUNNING_FILE)).ok()?).ok()?;
    (now - r.started_at < Duration::hours(RUNNING_STALE_HOURS)).then_some(r.started_at)
}

/// What `vaire status` reports: config health, the latest run, whether a run is going, and the
/// installed schedule. Content-free.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StatusReport {
    pub app_version: String,
    pub config_path: Option<PathBuf>,
    pub config_ok: bool,
    pub config_error: Option<String>,
    pub notes_path: Option<PathBuf>,
    pub last_run: Option<LastRun>,
    pub running_since: Option<DateTime<FixedOffset>>,
    pub schedule: Option<InstalledSchedule>,
}

/// Never fails: a config that does not load is reported in `config_error`.
pub fn status_report(
    config_path: Option<&Path>,
    state_dir: &Path,
    schedule: Option<InstalledSchedule>,
    now: DateTime<FixedOffset>,
) -> StatusReport {
    let config_path = config_path.map(Path::to_path_buf).or_else(crate::config::default_config_path);
    let loaded = match &config_path {
        Some(p) => crate::config::load_config(p).map_err(|e| e.to_string()),
        None => Err("no config path".to_string()),
    };
    let (config_ok, config_error, notes_path) = match loaded {
        Ok(cfg) => (true, None, Some(cfg.notes_repo_path)),
        Err(e) => (false, Some(e), None),
    };
    StatusReport {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        config_path,
        config_ok,
        config_error,
        notes_path,
        last_run: read_last_run(state_dir),
        running_since: running_since(state_dir, now),
        schedule,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    fn run(outcome: Outcome) -> LastRun {
        LastRun {
            started_at: t("2026-12-04T10:00:00-08:00"),
            finished_at: t("2026-12-04T10:01:00-08:00"),
            outcome,
            written: 2,
            moved: 0,
            unchanged: 1,
            skipped_final: 0,
            skipped_live_edit: 0,
            errors: 0,
            warnings: 0,
            per_source: BTreeMap::new(),
            conditions: vec![],
        }
    }

    fn outcome_of(r: &RunReport) -> Outcome {
        from_report(r, t("2026-12-04T10:00:00-08:00"), t("2026-12-04T10:01:00-08:00")).outcome
    }

    #[test]
    fn outcome_from_report() {
        assert_eq!(outcome_of(&RunReport::default()), Outcome::Ok);
        assert_eq!(outcome_of(&RunReport { degraded: true, ..Default::default() }), Outcome::Degraded);
        assert_eq!(outcome_of(&RunReport { errors: vec!["x".into()], ..Default::default() }), Outcome::Degraded);
        assert_eq!(
            outcome_of(&RunReport { another_run_active: true, degraded: true, ..Default::default() }),
            Outcome::SkippedLocked
        );
    }

    #[test]
    fn report_maps_sources_and_conditions() {
        let mut r = RunReport { written: 3, ..Default::default() };
        r.per_source.insert(SourceName::ClaudeMeetings, SourceStatus::NoNotes);
        r.per_source.insert(SourceName::Granola, SourceStatus::Ok);
        let l = from_report(&r, t("2026-12-04T10:00:00-08:00"), t("2026-12-04T10:01:00-08:00"));
        assert_eq!(l.written, 3);
        assert_eq!(l.per_source["claude_meetings"], "no_notes");
        assert_eq!(l.per_source["granola"], "ok");
    }

    #[test]
    fn fatal_run_stores_no_error_text() {
        let l = from_fatal("Raskolnikov's notes", t("2026-12-04T10:00:00-08:00"), t("2026-12-04T10:00:01-08:00"));
        assert_eq!(l.outcome, Outcome::Failed);
        assert_eq!(l.conditions, vec!["sync_failed".to_string()]);
        assert!(!serde_json::to_string(&l).unwrap().contains("Raskolnikov's notes"));
    }

    #[test]
    fn write_then_read_roundtrips() {
        let d = tempfile::tempdir().unwrap();
        let l = run(Outcome::Ok);
        write_last_run(d.path(), &l).unwrap();
        assert_eq!(read_last_run(d.path()), Some(l));
    }

    #[test]
    fn locked_runs_are_not_written() {
        let d = tempfile::tempdir().unwrap();
        let real = run(Outcome::Ok);
        write_last_run(d.path(), &real).unwrap();
        write_last_run(d.path(), &run(Outcome::SkippedLocked)).unwrap();
        assert_eq!(read_last_run(d.path()), Some(real));
    }

    #[test]
    fn read_last_run_tolerates_garbage_and_unknown_fields() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(read_last_run(d.path()), None);
        std::fs::write(d.path().join(LAST_RUN_FILE), "{ not json").unwrap();
        assert_eq!(read_last_run(d.path()), None);
        std::fs::write(
            d.path().join(LAST_RUN_FILE),
            r#"{"started_at":"2026-12-04T10:00:00-08:00","finished_at":"2026-12-04T10:01:00-08:00","outcome":"ok","future_field":1}"#,
        )
        .unwrap();
        let l = read_last_run(d.path()).unwrap();
        assert_eq!(l.outcome, Outcome::Ok);
        assert!(l.per_source.is_empty());
    }

    #[test]
    fn running_since_ignores_stale_markers() {
        let d = tempfile::tempdir().unwrap();
        let _g = mark_running(d.path(), t("2026-12-04T10:00:00-08:00")).unwrap();
        assert_eq!(running_since(d.path(), t("2026-12-04T13:00:00-08:00")), None);
        assert_eq!(running_since(d.path(), t("2026-12-04T10:10:00-08:00")), Some(t("2026-12-04T10:00:00-08:00")));
    }

    #[test]
    fn guard_removes_marker() {
        let d = tempfile::tempdir().unwrap();
        let g = mark_running(d.path(), t("2026-12-04T10:00:00-08:00")).unwrap();
        assert!(d.path().join(RUNNING_FILE).exists());
        drop(g);
        assert!(!d.path().join(RUNNING_FILE).exists());
    }

    #[test]
    fn status_report_with_missing_config() {
        let dir = tempfile::tempdir().unwrap();
        write_last_run(dir.path(), &run(Outcome::Ok)).unwrap();
        let missing = dir.path().join("missing.toml");
        let r = status_report(Some(&missing), dir.path(), None, t("2026-12-04T11:00:00-08:00"));
        assert!(!r.config_ok);
        assert!(r.config_error.is_some());
        assert_eq!(r.notes_path, None);
        assert_eq!(r.config_path, Some(missing));
        assert_eq!(r.last_run, Some(run(Outcome::Ok)));
        assert_eq!(r.app_version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn status_report_reads_last_run_and_schedule() {
        let dir = tempfile::tempdir().unwrap();
        let now = t("2026-12-04T11:00:00-08:00");
        write_last_run(dir.path(), &run(Outcome::Degraded)).unwrap();
        std::fs::write(
            dir.path().join(RUNNING_FILE),
            r#"{"started_at":"2026-12-04T10:59:00-08:00"}"#,
        )
        .unwrap();
        let sched = InstalledSchedule { program: PathBuf::from("/usr/bin/vaire"), interval_minutes: Some(30) };
        let r = status_report(Some(&dir.path().join("nope.toml")), dir.path(), Some(sched.clone()), now);
        assert_eq!(r.last_run.unwrap().outcome, Outcome::Degraded);
        assert_eq!(r.running_since, Some(t("2026-12-04T10:59:00-08:00")));
        assert_eq!(r.schedule, Some(sched));
        let json = serde_json::to_string(&status_report(None, dir.path(), None, now)).unwrap();
        let _: StatusReport = serde_json::from_str(&json).unwrap();
    }
}
