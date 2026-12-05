//! Desktop notifications after a sync run: auth problems, a busy or failing notes repo, an
//! extraction command that cannot start, and a failed run, each at most once per 24 hours.
//! Texts are fixed strings naming a source and an action only, never meeting content.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Duration, FixedOffset};

use crate::sync::RunReport;

const FILE: &str = "notified.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
    GranolaAuth,
    GoogleAuth,
    GitBusy,
    GitPull,
    GitPush,
    ExtractionSpawn,
    ExtractionKey,
    SyncFailed,
}

impl Condition {
    pub fn key(self) -> &'static str {
        match self {
            Condition::GranolaAuth => "granola_auth",
            Condition::GoogleAuth => "google_auth",
            Condition::GitBusy => "git_busy",
            Condition::GitPull => "git_pull",
            Condition::GitPush => "git_push",
            Condition::ExtractionSpawn => "extraction_spawn",
            Condition::ExtractionKey => "extraction_key",
            Condition::SyncFailed => "sync_failed",
        }
    }

    pub fn from_key(key: &str) -> Option<Condition> {
        [
            Condition::GranolaAuth,
            Condition::GoogleAuth,
            Condition::GitBusy,
            Condition::GitPull,
            Condition::GitPush,
            Condition::ExtractionSpawn,
            Condition::ExtractionKey,
            Condition::SyncFailed,
        ]
        .into_iter()
        .find(|c| c.key() == key)
    }

    /// The same conditions worded for the menu: no terminal commands.
    pub fn menu_text(self) -> &'static str {
        match self {
            Condition::GranolaAuth => "Granola needs signing in again",
            Condition::GoogleAuth => "Google needs signing in again",
            Condition::GitBusy => "The notes folder's git repository was busy",
            Condition::GitPull => "Pulling the notes repository failed",
            Condition::GitPush => "Notes were not committed or pushed",
            Condition::ExtractionSpawn => "Action items skipped: the extraction command could not start",
            Condition::ExtractionKey => "Action items skipped: the Anthropic API key is missing or was rejected",
            Condition::SyncFailed => "The last sync failed",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Condition::GranolaAuth => "Granola needs reconnecting: run `vaire auth granola`",
            Condition::GoogleAuth => "Google needs reconnecting: run `vaire auth google`",
            Condition::GitBusy => "git: repository busy; the notes repo was left alone",
            Condition::GitPull => "git pull of the notes repo failed; see the Vairë log",
            Condition::GitPush => "Notes were not committed or pushed; see the Vairë log",
            Condition::ExtractionSpawn => "Action items skipped: the extraction command could not start",
            Condition::ExtractionKey => {
                "Action items skipped: the Anthropic API key is missing or was rejected; run `vaire auth anthropic`"
            }
            Condition::SyncFailed => "Sync failed: run `vaire doctor` or see the Vairë log",
        }
    }
}

/// Conditions found in free-text problem lines (unavailable reasons, errors, a fatal error).
pub fn conditions<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<Condition> {
    let mut found = std::collections::BTreeSet::new();
    for line in lines {
        let l = line.to_lowercase();
        if l.contains("sign in again") {
            if l.contains("granola") {
                found.insert(Condition::GranolaAuth);
            }
            if l.contains("google") {
                found.insert(Condition::GoogleAuth);
            }
        }
        if l.contains("repository busy") {
            found.insert(Condition::GitBusy);
        } else if l.starts_with("git ") || l.starts_with("git:") {
            // Content-free git errors (`crate::git`): the pull before work, or committing and
            // pushing afterwards (including the pull before a push retry).
            if l.starts_with("git pull") && !l.contains("push") {
                found.insert(Condition::GitPull);
            } else {
                found.insert(Condition::GitPush);
            }
        }
        if l.contains("could not start the extraction command") {
            found.insert(Condition::ExtractionSpawn);
        }
        if l.contains("no anthropic api key stored")
            || l.contains("the credential store is unavailable")
            || l.contains("anthropic api request failed (http 401)")
            || l.contains("anthropic api request failed (http 403)")
        {
            found.insert(Condition::ExtractionKey);
        }
    }
    found.into_iter().collect()
}

/// Conditions for a run that ended in a fatal error: any found in its text, plus `SyncFailed`.
pub fn fatal_conditions(error_text: &str) -> Vec<Condition> {
    let mut c = conditions([error_text]);
    c.push(Condition::SyncFailed);
    c.sort();
    c.dedup();
    c
}

pub fn conditions_in_report(r: &RunReport) -> Vec<Condition> {
    conditions(r.unavailable.values().chain(&r.errors).chain(&r.warnings).map(String::as_str))
}

pub fn due(last: Option<DateTime<FixedOffset>>, now: DateTime<FixedOffset>) -> bool {
    // A clock that went backwards counts as due, so it cannot silence notifications.
    last.is_none_or(|l| now < l || now - l >= Duration::hours(24))
}

fn load(state_dir: &Path) -> BTreeMap<String, DateTime<FixedOffset>> {
    std::fs::read_to_string(state_dir.join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Sends each due condition's notification through `send(title, text)` and records the time in
/// `state_dir/notified.json` (outside the notes repo). Returns the conditions that were sent.
/// True when `exe` is the copy of `vaire` that came with the menu app: inside a macOS bundle,
/// beside `vaire-menubar` (the Windows install folder, the `.deb`), or the AppImage's copy. Its
/// notifications then use the menu's wording, since the person may have no terminal set up.
pub fn runs_from_menu_app(exe: &Path, is_file: &dyn Fn(&Path) -> bool) -> bool {
    let comps: Vec<_> = exe.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let in_bundle = comps.windows(3).any(|w| w[0].ends_with(".app") && w[1] == "Contents" && w[2] == "MacOS");
    let gui = if cfg!(windows) { "vaire-menubar.exe" } else { "vaire-menubar" };
    in_bundle || exe.parent().is_some_and(|d| d.ends_with(".local/share/vaire/bin") || is_file(&d.join(gui)))
}

/// `menu_app` (see `runs_from_menu_app`) picks `Condition::menu_text` over `Condition::text`.
pub fn notify_due(conds: &[Condition], state_dir: &Path, now: DateTime<FixedOffset>, menu_app: bool, send: &mut dyn FnMut(&str, &str) -> bool) -> Vec<Condition> {
    let mut last = load(state_dir);
    let mut sent = Vec::new();
    for &c in conds {
        if due(last.get(c.key()).copied(), now) {
            // A notification that did not go out must not silence the condition for 24 h.
            let text = if menu_app { c.menu_text() } else { c.text() };
            if send("Vairë", text) {
                last.insert(c.key().to_string(), now);
                sent.push(c);
            }
        }
    }
    if !sent.is_empty() {
        let written = std::fs::create_dir_all(state_dir)
            .and_then(|_| std::fs::write(state_dir.join(FILE), serde_json::to_string_pretty(&last).expect("map serializes")));
        if let Err(e) = written {
            tracing::warn!(error_kind = ?e.kind(), "could not record notification times");
        }
    }
    sent
}

/// Shows a notification on macOS (true when osascript succeeded); logs only elsewhere (true).
pub fn desktop(title: &str, text: &str) -> bool {
    tracing::info!(notification = text, "notify");
    if cfg!(target_os = "macos") {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("display notification \"{}\" with title \"{}\"", esc(text), esc(title));
        return std::process::Command::new("osascript")
            .args(["-e", &script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    const ALL: [Condition; 8] = [
        Condition::GranolaAuth,
        Condition::GoogleAuth,
        Condition::GitBusy,
        Condition::GitPull,
        Condition::GitPush,
        Condition::ExtractionSpawn,
        Condition::ExtractionKey,
        Condition::SyncFailed,
    ];

    #[test]
    fn bundled_program_is_told_apart_from_a_terminal_install() {
        let none = |_: &Path| false;
        assert!(runs_from_menu_app(Path::new("/Applications/Vaire.app/Contents/MacOS/vaire"), &none));
        assert!(runs_from_menu_app(Path::new("/home/sonia/.local/share/vaire/bin/vaire"), &none));
        // Beside the GUI (Windows install folder, the .deb's /usr/bin).
        let gui = Path::new("/usr/bin").join(if cfg!(windows) { "vaire-menubar.exe" } else { "vaire-menubar" });
        assert!(runs_from_menu_app(Path::new("/usr/bin/vaire"), &|p| p == gui));
        assert!(!runs_from_menu_app(Path::new("/usr/bin/vaire"), &none));
        assert!(!runs_from_menu_app(Path::new("/home/sonia/.cargo/bin/vaire"), &none));
    }

    #[test]
    fn menu_app_notifications_name_no_commands() {
        let d = tempfile::tempdir().unwrap();
        let mut texts = Vec::new();
        let mut send = |_: &str, text: &str| {
            texts.push(text.to_string());
            true
        };
        notify_due(&[Condition::GranolaAuth], d.path(), t("2026-12-02T10:00:00-08:00"), true, &mut send);
        assert_eq!(texts, [Condition::GranolaAuth.menu_text()]);
        let d = tempfile::tempdir().unwrap();
        texts.clear();
        let mut send = |_: &str, text: &str| {
            texts.push(text.to_string());
            true
        };
        notify_due(&[Condition::GranolaAuth], d.path(), t("2026-12-02T10:00:00-08:00"), false, &mut send);
        assert_eq!(texts, [Condition::GranolaAuth.text()]);
    }

    #[test]
    fn menu_text_has_no_commands() {
        for c in ALL {
            let t = c.menu_text();
            assert!(!t.is_empty());
            assert!(!t.contains('`') && !t.contains("vaire "), "{t}");
        }
    }

    #[test]
    fn from_key_roundtrips_every_condition() {
        for c in ALL {
            assert_eq!(Condition::from_key(c.key()), Some(c));
        }
        assert_eq!(Condition::from_key("nope"), None);
    }

    #[test]
    fn auth_and_git_conditions_are_detected() {
        let c = conditions(["granola session expired; sign in again", "gemini: whatever"]);
        assert_eq!(c, vec![Condition::GranolaAuth]);
        let c = conditions(["calendar unavailable: google calendar events.list: HTTP 401; sign in again"]);
        assert_eq!(c, vec![Condition::GoogleAuth]);
        let c = conditions(["google: session expired or missing; sign in again", "granola session expired; sign in again", crate::git::BUSY]);
        assert_eq!(c, vec![Condition::GranolaAuth, Condition::GoogleAuth, Condition::GitBusy]);
        assert!(conditions(["google drive files.list: network error", "granola rate limit"]).is_empty());
    }

    #[test]
    fn report_conditions_read_unavailable_and_errors() {
        use crate::model::SourceName;
        let mut r = RunReport::default();
        r.unavailable.insert(SourceName::Granola, "granola session expired; sign in again".into());
        r.errors.push(crate::git::BUSY.into());
        assert_eq!(conditions_in_report(&r), vec![Condition::GranolaAuth, Condition::GitBusy]);
    }

    #[test]
    fn at_most_once_per_24_hours() {
        assert!(due(None, t("2026-12-02T10:00:00-08:00")));
        assert!(!due(Some(t("2026-12-02T10:00:00-08:00")), t("2026-12-03T09:59:00-08:00")));
        assert!(due(Some(t("2026-12-02T10:00:00-08:00")), t("2026-12-03T10:00:00-08:00")));
        // A clock that went backwards must not silence notifications forever.
        assert!(due(Some(t("2026-12-09T10:00:00-08:00")), t("2026-12-02T10:00:00-08:00")));
    }

    #[test]
    fn notify_due_records_and_throttles_per_condition() {
        let d = tempfile::tempdir().unwrap();
        let mut sent: Vec<String> = Vec::new();
        let mut send = |title: &str, text: &str| {
            sent.push(format!("{title}|{text}"));
            true
        };
        let now = t("2026-12-02T10:00:00-08:00");
        let got = notify_due(&[Condition::GranolaAuth, Condition::GitBusy], d.path(), now, false, &mut send);
        assert_eq!(got, vec![Condition::GranolaAuth, Condition::GitBusy]);
        // Same conditions two hours later: nothing. A new condition: sent.
        let got = notify_due(&[Condition::GranolaAuth, Condition::GoogleAuth], d.path(), t("2026-12-02T12:00:00-08:00"), false, &mut send);
        assert_eq!(got, vec![Condition::GoogleAuth]);
        // Next day: due again.
        let got = notify_due(&[Condition::GranolaAuth], d.path(), t("2026-12-03T10:30:00-08:00"), false, &mut send);
        assert_eq!(got, vec![Condition::GranolaAuth]);
        assert_eq!(sent.len(), 4);
        assert!(sent[0].contains("vaire auth granola"), "{}", sent[0]);
    }

    #[test]
    fn corrupt_state_file_does_not_block_notifications() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("notified.json"), "{not json").unwrap();
        let mut n = 0;
        let got = notify_due(&[Condition::GitBusy], d.path(), t("2026-12-02T10:00:00-08:00"), false, &mut |_, _| {
            n += 1;
            true
        });
        assert_eq!((got.len(), n), (1, 1));
    }

    #[test]
    fn git_failures_are_detected() {
        // Strings as `crate::git` produces them.
        assert_eq!(conditions(["git pull failed (exit 1)"]), vec![Condition::GitPull]);
        assert_eq!(conditions(["git pull could not run: NotFound"]), vec![Condition::GitPull]);
        assert_eq!(conditions(["git pull hit a rebase conflict; rebase aborted, commits left local"]), vec![Condition::GitPull]);
        for push in [
            "git push rejected twice",
            "git push rejected and the pull before the retry failed",
            "git pull before the push retry hit a rebase conflict; rebase aborted, commits left local",
            "git: the notes branch has no upstream to push to",
            "git commit failed (exit 1)",
        ] {
            assert_eq!(conditions([push]), vec![Condition::GitPush], "{push}");
        }
        assert_eq!(conditions([crate::git::BUSY]), vec![Condition::GitBusy]);
        // A meeting key never looks like a git error.
        assert!(conditions(["unsched-granola-abc: write failed"]).is_empty());
    }

    #[test]
    fn extraction_spawn_is_detected_from_the_report_line() {
        let line = format!("evt1_20261202T180000Z: extraction failed: {}", crate::extract::ExtractError::Spawn);
        assert_eq!(conditions([line.as_str()]), vec![Condition::ExtractionSpawn]);
        assert!(conditions(["evt1: extraction failed: the extraction output was not valid"]).is_empty());
    }

    #[test]
    fn extraction_key_problems_are_detected() {
        for line in [
            "extraction: no Anthropic API key stored; run `vaire auth anthropic`",
            "extraction: the credential store is unavailable",
            "k1: extraction failed: Anthropic API request failed (http 401)",
            "k1: extraction failed: Anthropic API request failed (http 403)",
        ] {
            assert_eq!(conditions([line]), vec![Condition::ExtractionKey], "{line}");
        }
        assert!(conditions(["k1: extraction failed: Anthropic API request failed (http 500)"]).is_empty());
        assert!(Condition::ExtractionKey.text().contains("vaire auth anthropic"));
        let d = tempfile::tempdir().unwrap();
        let mut n = 0;
        let mut send = |_: &str, _: &str| {
            n += 1;
            true
        };
        let got = notify_due(&[Condition::ExtractionKey], d.path(), t("2026-12-02T10:00:00-08:00"), false, &mut send);
        assert_eq!(got, vec![Condition::ExtractionKey]);
        let got = notify_due(&[Condition::ExtractionKey], d.path(), t("2026-12-02T12:00:00-08:00"), false, &mut send);
        assert!(got.is_empty());
        assert_eq!(n, 1);
    }

    #[test]
    fn report_conditions_include_git_and_extraction_failures() {
        let mut r = RunReport::default();
        r.errors.push("git pull failed (exit 128)".into());
        r.errors.push("k1: extraction failed: could not start the extraction command".into());
        r.errors.push("k2: extraction failed: could not start the extraction command".into());
        r.errors.push("git push rejected twice".into());
        assert_eq!(conditions_in_report(&r), vec![Condition::GitPull, Condition::GitPush, Condition::ExtractionSpawn]);
    }

    #[test]
    fn a_fatal_error_always_notifies_sync_failed() {
        assert_eq!(fatal_conditions("cannot read /x/.vaire/state.json"), vec![Condition::SyncFailed]);
        assert_eq!(
            fatal_conditions("google: session expired or missing; sign in again"),
            vec![Condition::GoogleAuth, Condition::SyncFailed]
        );
    }

    #[test]
    fn persistent_sync_failure_notifies_once_a_day() {
        let d = tempfile::tempdir().unwrap();
        let mut n = 0;
        let mut send = |_: &str, text: &str| {
            assert_eq!(text, Condition::SyncFailed.text());
            n += 1;
            true
        };
        for h in 0..30 {
            let at = t("2026-12-02T10:00:00-08:00") + Duration::hours(h);
            notify_due(&fatal_conditions("bad config"), d.path(), at, false, &mut send);
        }
        assert_eq!(n, 2, "hourly failures over 30 hours notify twice");
    }

    #[test]
    fn texts_are_content_free() {
        for c in [
            Condition::GranolaAuth,
            Condition::GoogleAuth,
            Condition::GitBusy,
            Condition::GitPull,
            Condition::GitPush,
            Condition::ExtractionSpawn,
            Condition::SyncFailed,
        ] {
            assert!(!c.text().is_empty() && c.text().len() < 100);
        }
        assert_eq!(Condition::GoogleAuth.text(), "Google needs reconnecting: run `vaire auth google`");
    }

    #[test]
    fn a_failed_delivery_is_not_recorded_and_is_retried_next_run() {
        let d = tempfile::tempdir().unwrap();
        let got = notify_due(&[Condition::GoogleAuth], d.path(), t("2026-12-02T10:00:00-08:00"), false, &mut |_, _| false);
        assert!(got.is_empty());
        assert!(!d.path().join("notified.json").exists());
        let got = notify_due(&[Condition::GoogleAuth], d.path(), t("2026-12-02T11:00:00-08:00"), false, &mut |_, _| true);
        assert_eq!(got, vec![Condition::GoogleAuth]);
    }
}
