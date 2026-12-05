//! The tray menu's content: a pure model built from the status files, so it can be tested
//! without a display. Only counts, times and condition texts appear; never titles or content.

use chrono::{DateTime, Datelike, Duration, FixedOffset};
use serde::Serialize;
use vaire::notify::Condition;
use vaire::status::LastRun;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Icon {
    Normal,
    Syncing,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MenuModel {
    pub icon: Icon,
    pub status_line: String,
    /// Condition text and the Settings section that can fix it.
    pub condition_lines: Vec<(String, &'static str)>,
    pub sync_enabled: bool,
    pub sync_label: String,
}

pub const MISMATCH_TEXT: &str = "Vairë is syncing with a different copy of the program";
pub const NOT_SCHEDULED_TEXT: &str = "Vairë is not scheduled to sync";
pub const ALREADY_SYNCING: &str = "Already syncing";

/// What the installed schedule runs, as far as the app knows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    /// Not read yet, or there is no working config (setup installs the schedule itself).
    #[default]
    Unknown,
    NotInstalled,
    /// The schedule runs another copy of `vaire`.
    OtherCopy,
    /// The schedule runs this app's bundled `vaire`.
    ThisCopy,
}

/// The schedule's state from what `vaire status` reports. A missing schedule only counts once
/// the config loads, so a person still in setup is not told to turn syncing on.
pub fn report_schedule_state(
    config_ok: bool,
    installed: Option<&std::path::Path>,
    sidecar: &std::path::Path,
) -> ScheduleState {
    match installed {
        None if config_ok => ScheduleState::NotInstalled,
        None => ScheduleState::Unknown,
        Some(p) if schedule_mismatch(Some(p), sidecar) => ScheduleState::OtherCopy,
        Some(_) => ScheduleState::ThisCopy,
    }
}

pub fn menu_model(
    last: Option<&LastRun>,
    running: Option<DateTime<FixedOffset>>,
    schedule: ScheduleState,
    now: DateTime<FixedOffset>,
) -> MenuModel {
    let mut condition_lines: Vec<(String, &'static str)> = last
        .map(|l| {
            l.conditions
                .iter()
                .filter_map(|k| Condition::from_key(k))
                .map(|c| (c.menu_text().to_string(), section(c)))
                .collect()
        })
        .unwrap_or_default();
    match schedule {
        ScheduleState::OtherCopy => condition_lines.push((MISMATCH_TEXT.to_string(), "schedule")),
        ScheduleState::NotInstalled => {
            condition_lines.push((NOT_SCHEDULED_TEXT.to_string(), "schedule"))
        }
        ScheduleState::Unknown | ScheduleState::ThisCopy => {}
    }
    let syncing = running.is_some();
    let status_line = if syncing {
        "Syncing…".to_string()
    } else {
        match last {
            None => "Not synced yet".to_string(),
            Some(l) => format!(
                "Last sync {} · {} updated",
                when(l.finished_at, now),
                l.written + l.moved
            ),
        }
    };
    let icon = if syncing {
        Icon::Syncing
    } else if !condition_lines.is_empty() {
        Icon::Warning
    } else {
        Icon::Normal
    };
    MenuModel {
        icon,
        status_line,
        condition_lines,
        sync_enabled: !syncing,
        sync_label: if syncing { "Syncing…" } else { "Sync now" }.to_string(),
    }
}

/// The Settings section that can fix a condition.
fn section(c: Condition) -> &'static str {
    match c {
        Condition::GranolaAuth => "sources",
        Condition::GoogleAuth => "google",
        Condition::ExtractionSpawn | Condition::ExtractionKey => "actions",
        Condition::GitBusy | Condition::GitPull | Condition::GitPush => "notes",
        Condition::SyncFailed => "checks",
    }
}

/// `10:03` today, `Mon 10:03` within a week, else `3 Dec`, in the offset of `now`.
fn when(t: DateTime<FixedOffset>, now: DateTime<FixedOffset>) -> String {
    let t = t.with_timezone(now.offset());
    if t.date_naive() == now.date_naive() {
        t.format("%H:%M").to_string()
    } else if t <= now && now - t < Duration::days(7) {
        t.format("%a %H:%M").to_string()
    } else {
        format!("{} {}", t.day(), t.format("%b"))
    }
}

/// While a run that Sync now did not start is going, the status line says so.
pub fn with_already_syncing(mut model: MenuModel) -> MenuModel {
    model.status_line = ALREADY_SYNCING.to_string();
    model
}

/// Every Settings section id a window may be opened on, in page order.
pub const SECTIONS: &[&str] = &[
    "you", "notes", "calendar", "sources", "google", "actions", "schedule", "advanced",
];

/// The window and optional Settings section a menu condition line opens. `checks` (the
/// sync_failed condition) is its own window, not a Settings section.
pub fn condition_target(section: &'static str) -> (&'static str, Option<&'static str>) {
    if section == "checks" {
        ("checks", None)
    } else {
        ("settings", Some(section))
    }
}

/// Window title and UI route for a window label and optional section. Both are checked against
/// fixed lists, so the route is safe to hand to the page.
pub fn window_target(
    label: &str,
    section: Option<&str>,
) -> Result<(&'static str, String), &'static str> {
    if section.is_some_and(|s| !SECTIONS.contains(&s)) {
        return Err("unknown section");
    }
    match label {
        "setup" => Ok(("Set up Vairë", "setup".to_string())),
        "settings" => Ok((
            "Vairë Settings",
            section.map_or("settings".to_string(), |s| format!("settings/{s}")),
        )),
        "checks" => Ok(("Vairë checks", "checks".to_string())),
        "status" => Ok(("Vairë", "status".to_string())),
        _ => Err("unknown window"),
    }
}

/// How long "Already syncing" is kept when running.json was never seen after Sync now found a
/// run going (the marker may lag the lock): two poll cycles.
pub const ALREADY_SYNCING_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether to keep showing "Already syncing". `seen_running` records that the marker has been
/// seen since the flag was set. Once seen and then gone, the run ended: clear. If it was never
/// seen, keep the flag for `ALREADY_SYNCING_GRACE` so a marker that is not written yet does not
/// clear it at the first look.
pub fn keep_already_syncing(
    seen_running: &mut bool,
    running: bool,
    age: std::time::Duration,
) -> bool {
    if running {
        *seen_running = true;
        true
    } else if *seen_running {
        false
    } else {
        age < ALREADY_SYNCING_GRACE
    }
}

/// The menu is rebuilt at least every this many polls, so its time label ages.
pub const REFRESH_EVERY: u64 = 6;

/// Whether poll number `tick` rebuilds the menu: the status files changed, "Already syncing"
/// is showing (it expires by time), or it is time for the regular refresh.
pub fn poll_refresh(changed: bool, waiting: bool, tick: u64) -> bool {
    changed || waiting || tick.is_multiple_of(REFRESH_EVERY)
}

/// True when the installed schedule runs a different program than this app's bundled one
/// (`sidecar`). Both paths are canonicalized, so a symlink to the bundled copy is the same
/// program; an installed path that cannot be canonicalized (it is gone) is compared as given.
pub fn schedule_mismatch(installed: Option<&std::path::Path>, sidecar: &std::path::Path) -> bool {
    let Some(installed) = installed else {
        return false;
    };
    match (installed.canonicalize(), sidecar.canonicalize()) {
        (Ok(a), Ok(b)) => a != b,
        // The installed program is gone, or the sidecar cannot be resolved: compare as given.
        _ => installed != sidecar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vaire::status::Outcome;

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    fn run(finished: &str, written: usize, moved: usize, conditions: &[&str]) -> LastRun {
        LastRun {
            started_at: at(finished),
            finished_at: at(finished),
            outcome: Outcome::Ok,
            written,
            moved,
            unchanged: 0,
            skipped_final: 0,
            skipped_live_edit: 0,
            errors: 0,
            warnings: 0,
            per_source: Default::default(),
            conditions: conditions.iter().map(|s| s.to_string()).collect(),
        }
    }

    // 2026-12-04 is a Friday.
    const NOW: &str = "2026-12-04T12:00:00-08:00";

    #[test]
    fn not_synced_yet() {
        let m = menu_model(None, None, ScheduleState::ThisCopy, at(NOW));
        assert_eq!(m.status_line, "Not synced yet");
        assert_eq!(m.icon, Icon::Normal);
        assert!(m.sync_enabled);
        assert_eq!(m.sync_label, "Sync now");
        assert!(m.condition_lines.is_empty());
    }

    #[test]
    fn last_sync_line_formats() {
        let now = at(NOW);
        // Today, finished in another offset: shown in now's offset (18:03Z = 10:03 -08:00).
        let m = menu_model(
            Some(&run("2026-12-04T18:03:00+00:00", 30, 4, &[])),
            None,
            ScheduleState::ThisCopy,
            now,
        );
        assert_eq!(m.status_line, "Last sync 10:03 · 34 updated");
        // This week.
        let m = menu_model(
            Some(&run("2026-12-01T10:03:00-08:00", 1, 0, &[])),
            None,
            ScheduleState::ThisCopy,
            now,
        );
        assert_eq!(m.status_line, "Last sync Tue 10:03 · 1 updated");
        // Older.
        let m = menu_model(
            Some(&run("2026-11-03T10:03:00-08:00", 0, 0, &[])),
            None,
            ScheduleState::ThisCopy,
            now,
        );
        assert_eq!(m.status_line, "Last sync 3 Nov · 0 updated");
    }

    #[test]
    fn running_disables_sync() {
        let m = menu_model(
            Some(&run("2026-12-04T09:00:00-08:00", 1, 0, &[])),
            Some(at(NOW)),
            ScheduleState::ThisCopy,
            at(NOW),
        );
        assert_eq!(m.status_line, "Syncing…");
        assert_eq!(m.sync_label, "Syncing…");
        assert!(!m.sync_enabled);
        assert_eq!(m.icon, Icon::Syncing);
    }

    #[test]
    fn conditions_map_to_sections() {
        let keys = [
            "granola_auth",
            "google_auth",
            "extraction_key",
            "git_pull",
            "sync_failed",
            "bogus",
        ];
        let m = menu_model(
            Some(&run("2026-12-04T09:00:00-08:00", 0, 0, &keys)),
            None,
            ScheduleState::ThisCopy,
            at(NOW),
        );
        let sections: Vec<&str> = m.condition_lines.iter().map(|(_, s)| *s).collect();
        assert_eq!(
            sections,
            ["sources", "google", "actions", "notes", "checks"]
        );
        assert_eq!(m.condition_lines[0].0, Condition::GranolaAuth.menu_text());
        assert_eq!(m.icon, Icon::Warning);
    }

    #[test]
    fn mismatch_adds_warning_and_icon() {
        let m = menu_model(None, None, ScheduleState::OtherCopy, at(NOW));
        assert_eq!(
            m.condition_lines,
            vec![(MISMATCH_TEXT.to_string(), "schedule")]
        );
        assert_eq!(m.icon, Icon::Warning);
    }

    #[test]
    fn no_schedule_adds_a_condition_line() {
        let m = menu_model(None, None, ScheduleState::NotInstalled, at(NOW));
        assert_eq!(
            m.condition_lines,
            vec![(NOT_SCHEDULED_TEXT.to_string(), "schedule")]
        );
        assert_eq!(NOT_SCHEDULED_TEXT, "Vairë is not scheduled to sync");
        assert_eq!(m.icon, Icon::Warning);
        // Not known yet (no config, or the program did not answer): no line.
        let m = menu_model(None, None, ScheduleState::Unknown, at(NOW));
        assert!(m.condition_lines.is_empty());
        assert_eq!(m.icon, Icon::Normal);
    }

    #[test]
    fn schedule_state_from_the_report() {
        let bundled = std::path::Path::new("/nonexistent/Vaire.app/vaire");
        let other = std::path::Path::new("/nonexistent/.cargo/bin/vaire");
        assert_eq!(
            report_schedule_state(true, None, bundled),
            ScheduleState::NotInstalled
        );
        assert_eq!(
            report_schedule_state(true, Some(other), bundled),
            ScheduleState::OtherCopy
        );
        assert_eq!(
            report_schedule_state(true, Some(bundled), bundled),
            ScheduleState::ThisCopy
        );
        // A config that does not load (setup not done yet): not reported as missing.
        assert_eq!(
            report_schedule_state(false, None, bundled),
            ScheduleState::Unknown
        );
        assert_eq!(
            report_schedule_state(false, Some(other), bundled),
            ScheduleState::OtherCopy
        );
    }

    #[test]
    fn sync_now_while_running_reports_already_syncing() {
        use crate::cli::{Cli, SyncStart};
        let dir = tempfile::tempdir().unwrap();
        let now = chrono::Local::now().fixed_offset();
        let _guard = vaire::status::mark_running(dir.path(), now).unwrap();
        let cli = Cli::new_with_state_dir(
            std::path::PathBuf::from("/nonexistent/vaire"),
            dir.path().to_path_buf(),
        );
        assert_eq!(cli.sync_now().unwrap(), SyncStart::AlreadyRunning);
        let running = vaire::status::running_since(dir.path(), now);
        let m = with_already_syncing(menu_model(None, running, ScheduleState::ThisCopy, now));
        assert_eq!(m.status_line, ALREADY_SYNCING);
        assert!(!m.sync_enabled);
    }

    #[test]
    fn menu_refreshes_on_change_and_every_sixth_poll() {
        assert!(poll_refresh(true, false, 1));
        assert!(poll_refresh(false, true, 1));
        for tick in 1..6 {
            assert!(!poll_refresh(false, false, tick), "{tick}");
        }
        // Every 30 s at a 5 s poll, so "Last sync 10:03" turns into "Mon 10:03" on time.
        assert!(poll_refresh(false, false, 6));
        assert!(poll_refresh(false, false, 12));
        assert_eq!(REFRESH_EVERY * 5, 30);
    }

    #[test]
    fn already_syncing_survives_a_marker_that_is_not_there_yet() {
        use std::time::Duration;
        let mut seen = false;
        // Marker not written yet: kept through the grace period, then dropped.
        assert!(keep_already_syncing(
            &mut seen,
            false,
            Duration::from_secs(1)
        ));
        assert!(!seen);
        assert!(!keep_already_syncing(
            &mut seen,
            false,
            ALREADY_SYNCING_GRACE
        ));
        // Marker seen, then gone: the run ended, so clear at once even inside the grace period.
        let mut seen = false;
        assert!(keep_already_syncing(
            &mut seen,
            true,
            Duration::from_secs(1)
        ));
        assert!(seen);
        assert!(!keep_already_syncing(
            &mut seen,
            false,
            Duration::from_secs(2)
        ));
        // Still running: kept however long it takes.
        assert!(keep_already_syncing(
            &mut seen,
            true,
            Duration::from_secs(3600)
        ));
    }

    #[test]
    fn window_target_allows_only_known_labels_and_sections() {
        assert_eq!(
            window_target("settings", Some("google")).unwrap().1,
            "settings/google"
        );
        assert_eq!(window_target("checks", None).unwrap().1, "checks");
        for bad in ["x'; alert(1); '", "", "../x", "sources/x"] {
            assert_eq!(window_target("settings", Some(bad)), Err("unknown section"));
        }
        assert_eq!(
            window_target("x'; alert(1); '", None),
            Err("unknown window")
        );
        // The ids in SECTIONS are the ones Settings.svelte has `sec-<id>` anchors for.
        let page = include_str!("../ui/src/windows/Settings.svelte");
        for id in SECTIONS {
            assert!(page.contains(&format!("id=\"sec-{id}\"")), "{id}");
        }
        // Every section the menu can produce opens a real window and section.
        for (_, s) in menu_model(
            Some(&run(
                "2026-12-04T09:00:00-08:00",
                0,
                0,
                &[
                    "granola_auth",
                    "google_auth",
                    "extraction_key",
                    "git_pull",
                    "sync_failed",
                ],
            )),
            None,
            ScheduleState::NotInstalled,
            at(NOW),
        )
        .condition_lines
        {
            let (label, section) = condition_target(s);
            assert!(window_target(label, section).is_ok(), "{s}");
        }
        assert_eq!(condition_target("checks"), ("checks", None));
        assert_eq!(condition_target("google"), ("settings", Some("google")));
    }

    #[cfg(unix)]
    #[test]
    fn schedule_mismatch_compares_canonical_paths() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("Vaire.app/vaire");
        std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
        std::fs::write(&sidecar, "").unwrap();
        // The same path, and a symlink to the sidecar, are the same program.
        assert!(!schedule_mismatch(Some(&sidecar), &sidecar));
        let link = dir.path().join("bin-vaire");
        std::os::unix::fs::symlink(&sidecar, &link).unwrap();
        assert!(!schedule_mismatch(Some(&link), &sidecar));
        // Another copy differs, whether or not it exists.
        let other = dir.path().join(".cargo/bin/vaire");
        assert!(schedule_mismatch(Some(&other), &sidecar));
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "").unwrap();
        assert!(schedule_mismatch(Some(&other), &sidecar));
        // No schedule, no mismatch.
        assert!(!schedule_mismatch(None, &sidecar));
        // A sidecar that does not exist (a dev build) still equals itself as given.
        let missing = dir.path().join("target/debug/vaire");
        assert!(!schedule_mismatch(Some(&missing), &missing));
    }
}
