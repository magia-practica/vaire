//! `vaire doctor`: one content-free line per check. Read-only, except that the calendar check
//! may trigger the EventKit permission prompt on macOS.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::calendar::CalendarProvider;
use crate::config::{CalendarProviderKind, Config, ExtractionMode};
use crate::git::{Git, RepoKind};

const NET_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub level: Level,
    pub name: String,
    #[serde(rename = "detail")]
    pub text: String,
}

impl Check {
    fn new(level: Level, name: &str, text: impl Into<String>) -> Check {
        Check { level, name: name.to_string(), text: text.into() }
    }
    fn ok(name: &str, text: impl Into<String>) -> Check {
        Check::new(Level::Ok, name, text)
    }
    fn warn(name: &str, text: impl Into<String>) -> Check {
        Check::new(Level::Warn, name, text)
    }
    fn fail(name: &str, text: impl Into<String>) -> Check {
        Check::new(Level::Fail, name, text)
    }
}

impl std::fmt::Display for Check {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let level = match self.level {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
        };
        write!(f, "{level:<4} {}: {}", self.name, self.text)
    }
}

/// A warning when Yogurt is enabled but its helper is not installed. `program` is the helper's
/// path when installed.
pub fn yogurt_check(enabled: bool, program: Option<&Path>) -> Option<Check> {
    (enabled && program.is_none())
        .then(|| Check::warn("yogurt", "not installed — set sources.yogurt.enabled = false or install Yogurt"))
}

/// The client file holds an OAuth client secret: group and world access are too wide.
pub fn client_file_mode_check(mode: u32) -> Level {
    if mode & 0o077 != 0 { Level::Warn } else { Level::Ok }
}

pub fn client_file_check(path: &Path) -> Check {
    const NAME: &str = "google client file";
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return Check::fail(NAME, format!("not found at {}; download the OAuth client JSON from Google Cloud there", path.display())),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if client_file_mode_check(mode) == Level::Warn {
            return Check::warn(NAME, format!("permissions are {mode:o}, wider than 600; run `chmod 600 {}`", path.display()));
        }
    }
    let _ = meta;
    Check::ok(NAME, "found")
}

/// The scheduled job's PATH when nothing is installed (launchd's default).
pub const DEFAULT_JOB_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// Warns when the extraction runner cannot be found on the PATH the scheduled job will have.
/// `job_path` is a launchd PATH, so it is POSIX whatever the host: `:`-separated, and a runner
/// is absolute when it starts with `/`.
pub fn runner_job_path_check(runner: &str, job_path: &str, installed: bool, is_file: &dyn Fn(&Path) -> bool) -> Option<Check> {
    const NAME: &str = "claude schedule";
    if runner.starts_with('/') {
        return (!is_file(Path::new(runner))).then(|| Check::warn(NAME, format!("extraction.runner {runner} does not exist")));
    }
    if job_path.split(':').filter(|d| !d.is_empty()).any(|d| is_file(&Path::new(d).join(runner))) {
        return None;
    }
    let text = if installed {
        format!("`{runner}` is not on the PATH baked into the installed schedule; re-run `vaire install-schedule` or set an absolute extraction.runner")
    } else {
        format!("`{runner}` is not on the scheduled job's default PATH ({DEFAULT_JOB_PATH}); run `vaire install-schedule` (it adds the runner's folder) or set an absolute extraction.runner")
    };
    Some(Check::warn(NAME, text))
}

pub fn notes_repo_checks(root: &Path) -> Vec<Check> {
    const NAME: &str = "notes repo";
    if !root.is_dir() {
        return vec![Check::fail(NAME, format!("{} is not a directory", root.display()))];
    }
    let git = Git::new(root);
    let mut out = Vec::new();
    match git.kind() {
        RepoKind::NotRepo if git.enclosing_toplevel().is_some() => {
            out.push(Check::warn(
                NAME,
                "inside another git repository; Vairë won't commit there. Use the repository's top folder as notes_repo_path to version your notes",
            ));
            return out;
        }
        RepoKind::NotRepo => {
            out.push(Check::ok(NAME, "not a git repository; notes are written but not versioned or backed up by Vairë"));
            return out;
        }
        RepoKind::NoRemote => out.push(Check::warn(NAME, "git repository without a remote; commits locally, add a remote to back up")),
        RepoKind::Remote => out.push(Check::ok(NAME, "git repository with a remote")),
    }
    out.push(if git.busy() {
        Check::warn("notes repo busy", "a rebase, merge, cherry-pick or revert is in progress, or paths are unmerged; vaire skips git until it is resolved")
    } else {
        Check::ok("notes repo busy", "no operation in progress")
    });
    out.push(if git.autostash_left() {
        Check::warn("notes repo stash", "a failed autostash left an entry in `git stash`; resolve it with `git stash pop` or `git stash drop`")
    } else {
        Check::ok("notes repo stash", "no autostash left behind")
    });
    out
}

/// The extraction check for the configured mode. `has_key` is the credential-store lookup (its
/// error text is never shown); `claude` runs the Claude Code CLI check, only in Claude mode.
pub fn extraction_check(mode: ExtractionMode, has_key: anyhow::Result<bool>, claude: impl FnOnce() -> Check) -> Check {
    match mode {
        ExtractionMode::Claude => claude(),
        ExtractionMode::Api => match has_key {
            Ok(true) => Check::ok("anthropic api", "Anthropic API key stored"),
            Ok(false) => Check::fail("anthropic api", "no Anthropic API key stored; run `vaire auth anthropic`"),
            Err(_) => Check::fail("anthropic api", "credential store unavailable"),
        },
        ExtractionMode::Off => Check::warn("extraction", "action items, decisions and deadlines are turned off"),
    }
}

/// Claude Meetings pushes through git, so it needs a repository with a remote.
pub fn claude_meetings_check(enabled: bool, kind: RepoKind) -> Option<Check> {
    (enabled && kind != RepoKind::Remote).then(|| {
        Check::fail("claude meetings", "needs a notes folder that is a git repository with a remote; turn it off in the settings or use such a repository")
    })
}

async fn timed<T>(f: impl std::future::Future<Output = T>) -> Option<T> {
    tokio::time::timeout(NET_TIMEOUT, f).await.ok()
}

fn reconnect_hint(reconnect: bool, auth_cmd: &str) -> String {
    if reconnect {
        format!("session expired or missing; run `vaire {auth_cmd}`")
    } else {
        format!("could not get an access token; run `vaire {auth_cmd}` or check the network")
    }
}

async fn granola_check() -> Check {
    use crate::auth::granola::{access_token, GranolaReconnect};
    match timed(access_token()).await {
        Some(Ok(_)) => Check::ok("granola token", "present and usable"),
        Some(Err(e)) => Check::fail("granola token", reconnect_hint(e.is::<GranolaReconnect>(), "auth granola")),
        None => Check::fail("granola token", "timed out"),
    }
}

async fn google_token_check(client: &Path) -> Check {
    use crate::auth::google::{access_token, GoogleReconnect};
    match timed(access_token(client)).await {
        Some(Ok(_)) => Check::ok("google token", "refreshed"),
        Some(Err(e)) => Check::fail("google token", reconnect_hint(e.is::<GoogleReconnect>(), "auth google")),
        None => Check::fail("google token", "timed out"),
    }
}

async fn yogurt_list_check(program: &Path) -> Check {
    use crate::mcp::McpClient;
    use crate::sources::yogurt::YOGURT_ALLOW;
    let call = async {
        let client = McpClient::connect_stdio_with(program, &[], &[], YOGURT_ALLOW).await.map_err(|_| "could not start yogurt-mcp")?;
        client.call("list_meetings", serde_json::json!({ "limit": 1 })).await.map_err(|_| "list_meetings failed")?;
        Ok::<(), &str>(())
    };
    match timed(call).await {
        Some(Ok(())) => Check::ok("yogurt", "list_meetings works"),
        Some(Err(m)) => Check::fail("yogurt", m),
        None => Check::fail("yogurt", "timed out"),
    }
}

async fn calendar_check(cfg: &Config, client_file: Option<&Path>) -> Check {
    let name = "calendar";
    let provider: Box<dyn CalendarProvider> = match cfg.calendar.provider {
        CalendarProviderKind::Google => {
            let Some(file) = client_file else { return Check::fail(name, "no Google client file configured") };
            Box::new(crate::calendar::google::GoogleCalendar::new(crate::auth::google::KeyringAuth::new(file.to_path_buf()), cfg.timezone))
        }
        #[cfg(target_os = "macos")]
        CalendarProviderKind::Eventkit => Box::new(crate::calendar::eventkit::EventKitCalendar::new(cfg.timezone)),
        #[cfg(not(target_os = "macos"))]
        CalendarProviderKind::Eventkit => return Check::fail(name, "eventkit is only available on macOS"),
    };
    let now = Utc::now();
    match timed(provider.events(now - chrono::Duration::hours(1), now)).await {
        Some(Ok(_)) => Check::ok(name, "events readable"),
        Some(Err(e)) => Check::fail(name, e.to_string()),
        None => Check::fail(name, "timed out"),
    }
}

fn claude_check(runner: &str) -> Check {
    let out = std::process::Command::new(runner).arg("--version").stdin(std::process::Stdio::null()).output();
    match out {
        Ok(o) if o.status.success() => {
            let v = String::from_utf8_lossy(&o.stdout);
            Check::ok("claude", v.lines().next().unwrap_or("").trim().to_string())
        }
        Ok(_) => Check::fail("claude", format!("`{runner} --version` failed")),
        Err(_) => Check::fail("claude", format!("`{runner}` not found on PATH; install the Claude Code CLI or set extraction.runner")),
    }
}

/// Runs every check, handing each line to `emit` as it completes.
pub async fn run(config_path: &Path, emit: &mut dyn FnMut(Check)) {
    let cfg = match crate::config::load_config(config_path) {
        Ok(c) => {
            emit(Check::ok("config", format!("{} loaded", config_path.display())));
            c
        }
        Err(e) => {
            emit(Check::fail("config", format!("{e}; run `vaire init` to create one")));
            return;
        }
    };

    for c in notes_repo_checks(&cfg.notes_repo_path) {
        emit(c);
    }
    if let Some(c) = claude_meetings_check(cfg.sources.claude_meetings.enabled, Git::new(&cfg.notes_repo_path).kind()) {
        emit(c);
    }

    let needs_google = cfg.sources.gemini.enabled || cfg.calendar.provider == CalendarProviderKind::Google;
    let client_file: Option<PathBuf> = cfg.google.client_file.clone().or_else(crate::auth::google::default_client_file);
    let mut google_ready = false;
    if needs_google {
        match &client_file {
            Some(f) => {
                let c = client_file_check(f);
                google_ready = c.level != Level::Fail;
                emit(c);
            }
            None => emit(Check::fail("google client file", "no location configured; set google.client_file")),
        }
    }

    if cfg.sources.granola.enabled {
        emit(granola_check().await);
    }
    if needs_google && google_ready {
        emit(google_token_check(client_file.as_deref().expect("ready implies a file")).await);
    }

    if cfg.sources.yogurt.enabled {
        let program = crate::sync::yogurt_program(&cfg);
        if let Some(c) = yogurt_check(true, program.as_deref()) {
            emit(c);
        } else if let Some(p) = &program {
            emit(yogurt_list_check(p).await);
        }
    }

    let cal_file = client_file.as_deref().filter(|_| google_ready);
    emit(calendar_check(&cfg, cal_file).await);
    let mode = cfg.extraction.mode;
    // Only Api mode touches the credential store.
    let has_key = if mode == ExtractionMode::Api { crate::auth::anthropic::has_key() } else { Ok(false) };
    emit(extraction_check(mode, has_key, || claude_check(&cfg.extraction.runner)));
    if mode == ExtractionMode::Claude && cfg!(target_os = "macos") {
        let plist = crate::schedule::plist_path().and_then(|p| std::fs::read_to_string(p).ok());
        let job_path = plist.as_deref().and_then(crate::schedule::plist_path_env).unwrap_or_else(|| DEFAULT_JOB_PATH.to_string());
        emit(
            runner_job_path_check(&cfg.extraction.runner, &job_path, plist.is_some(), &|p| p.is_file())
                .unwrap_or_else(|| Check::ok("claude schedule", "the runner is reachable from the scheduled job")),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn check_serializes_as_level_name_detail() {
        let c = Check::warn("yogurt", "not installed");
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"level":"warn","name":"yogurt","detail":"not installed"}"#
        );
        let back: Check = serde_json::from_str(r#"{"level":"fail","name":"x","detail":"y"}"#).unwrap();
        assert_eq!(back, Check::fail("x", "y"));
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        git(d.path(), &["init", "-q"]);
        std::fs::write(d.path().join("a.txt"), "1").unwrap();
        git(d.path(), &["add", "."]);
        git(d.path(), &["commit", "-q", "-m", "init"]);
        d
    }

    fn find<'a>(c: &'a [Check], name: &str) -> &'a Check {
        c.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no check {name} in {c:?}"))
    }

    #[test]
    fn lines_are_level_name_text() {
        let c = |level| Check { level, name: "granola".into(), text: "token present".into() };
        assert_eq!(c(Level::Ok).to_string(), "ok   granola: token present");
        assert_eq!(c(Level::Warn).to_string(), "warn granola: token present");
        assert_eq!(c(Level::Fail).to_string(), "fail granola: token present");
    }

    #[test]
    fn yogurt_missing_is_a_warning_with_the_fix() {
        assert!(yogurt_check(false, None).is_none());
        let c = yogurt_check(true, None).unwrap();
        assert_eq!(c.level, Level::Warn);
        assert_eq!(c.text, "not installed — set sources.yogurt.enabled = false or install Yogurt");
        assert!(yogurt_check(true, Some(Path::new("/x/yogurt-mcp"))).is_none());
    }

    #[test]
    fn client_file_permissions_wider_than_600_warn() {
        assert_eq!(client_file_mode_check(0o600), Level::Ok);
        assert_eq!(client_file_mode_check(0o400), Level::Ok);
        assert_eq!(client_file_mode_check(0o640), Level::Warn);
        assert_eq!(client_file_mode_check(0o644), Level::Warn);
        assert_eq!(client_file_mode_check(0o666), Level::Warn);
    }

    #[test]
    fn client_file_missing_fails() {
        let d = tempfile::tempdir().unwrap();
        let c = client_file_check(&d.path().join("google-client.json"));
        assert_eq!((c.level, c.name.as_str()), (Level::Fail, "google client file"));
        assert!(c.text.contains("not found"), "{}", c.text);
    }

    #[cfg(unix)]
    #[test]
    fn client_file_on_disk_checks_mode() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("google-client.json");
        std::fs::write(&p, "{}").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let c = client_file_check(&p);
        assert_eq!(c.level, Level::Warn);
        assert!(c.text.contains("chmod 600"), "{}", c.text);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(client_file_check(&p).level, Level::Ok);
    }

    #[test]
    fn plain_folder_is_ok() {
        let d = tempfile::tempdir().unwrap();
        let c = notes_repo_checks(d.path());
        assert_eq!(c.len(), 1, "{c:?}");
        let n = find(&c, "notes repo");
        assert_eq!(n.level, Level::Ok);
        assert_eq!(n.text, "not a git repository; notes are written but not versioned or backed up by Vairë");
        let c = notes_repo_checks(&d.path().join("missing"));
        assert_eq!(find(&c, "notes repo").level, Level::Fail);
    }

    #[test]
    fn folder_inside_another_repo_warns() {
        let r = repo();
        let nested = r.path().join("notes");
        std::fs::create_dir(&nested).unwrap();
        let c = notes_repo_checks(&nested);
        assert_eq!(c.len(), 1, "{c:?}");
        let n = find(&c, "notes repo");
        assert_eq!(n.level, Level::Warn);
        assert!(n.text.starts_with("inside another git repository"), "{}", n.text);
    }

    #[test]
    fn repo_without_remote_warns() {
        let r = repo();
        let c = notes_repo_checks(r.path());
        let n = find(&c, "notes repo");
        assert_eq!(n.level, Level::Warn);
        assert_eq!(n.text, "git repository without a remote; commits locally, add a remote to back up");
        assert_eq!(find(&c, "notes repo busy").level, Level::Ok);
        assert_eq!(find(&c, "notes repo stash").level, Level::Ok);
        git(r.path(), &["remote", "add", "origin", "https://example.invalid/x.git"]);
        let c = notes_repo_checks(r.path());
        assert_eq!(find(&c, "notes repo").level, Level::Ok);
        assert_eq!(find(&c, "notes repo").text, "git repository with a remote");
        assert_eq!(find(&c, "notes repo busy").level, Level::Ok);
        assert_eq!(find(&c, "notes repo stash").level, Level::Ok);
    }

    #[test]
    fn extraction_check_covers_each_mode() {
        let claude = || Check::ok("claude", "1.0");
        let c = extraction_check(ExtractionMode::Claude, Ok(false), claude);
        assert_eq!((c.level, c.name.as_str()), (Level::Ok, "claude"));
        let boom = || -> Check { panic!("claude closure must not run outside Claude mode") };
        let c = extraction_check(ExtractionMode::Api, Ok(true), boom);
        assert_eq!((c.level, c.text.as_str()), (Level::Ok, "Anthropic API key stored"));
        let c = extraction_check(ExtractionMode::Api, Ok(false), boom);
        assert_eq!((c.level, c.text.as_str()), (Level::Fail, "no Anthropic API key stored; run `vaire auth anthropic`"));
        let c = extraction_check(ExtractionMode::Api, Err(anyhow::anyhow!("secret detail")), boom);
        assert_eq!((c.level, c.text.as_str()), (Level::Fail, "credential store unavailable"));
        let c = extraction_check(ExtractionMode::Off, Ok(true), boom);
        assert_eq!((c.level, c.text.as_str()), (Level::Warn, "action items, decisions and deadlines are turned off"));
    }

    #[test]
    fn claude_meetings_needs_a_remote() {
        assert!(claude_meetings_check(false, RepoKind::NotRepo).is_none());
        assert!(claude_meetings_check(true, RepoKind::Remote).is_none());
        for kind in [RepoKind::NotRepo, RepoKind::NoRemote] {
            let c = claude_meetings_check(true, kind).unwrap();
            assert_eq!(c.level, Level::Fail);
            assert_eq!(c.text, "needs a notes folder that is a git repository with a remote; turn it off in the settings or use such a repository");
        }
    }

    #[test]
    fn busy_repo_is_reported() {
        let r = repo();
        git(r.path(), &["remote", "add", "origin", "https://example.invalid/x.git"]);
        let gd = git(r.path(), &["rev-parse", "--absolute-git-dir"]);
        std::fs::write(Path::new(&gd).join("MERGE_HEAD"), git(r.path(), &["rev-parse", "HEAD"])).unwrap();
        let c = notes_repo_checks(r.path());
        let b = find(&c, "notes repo busy");
        assert_eq!(b.level, Level::Warn);
        assert!(b.text.contains("rebase, merge, cherry-pick or revert"), "{}", b.text);
    }

    #[test]
    fn leftover_autostash_is_reported_but_other_stashes_are_not() {
        let r = repo();
        git(r.path(), &["remote", "add", "origin", "https://example.invalid/x.git"]);
        std::fs::write(r.path().join("a.txt"), "2").unwrap();
        git(r.path(), &["stash", "push", "-q", "-m", "mine"]);
        let c = notes_repo_checks(r.path());
        assert_eq!(find(&c, "notes repo stash").level, Level::Ok);
        std::fs::write(r.path().join("a.txt"), "3").unwrap();
        let sha = git(r.path(), &["stash", "create"]);
        git(r.path(), &["stash", "store", "-m", "autostash", &sha]);
        let c = notes_repo_checks(r.path());
        let s = find(&c, "notes repo stash");
        assert_eq!(s.level, Level::Warn);
        assert!(s.text.contains("autostash") && s.text.contains("git stash"), "{}", s.text);
    }

    #[test]
    fn runner_missing_from_the_job_path_warns() {
        let present = |p: &Path| p == Path::new("/n/bin/claude");
        let w = runner_job_path_check("claude", DEFAULT_JOB_PATH, false, &present).unwrap();
        assert_eq!((w.level, w.name.as_str()), (Level::Warn, "claude schedule"));
        assert!(w.text.contains("install-schedule") && w.text.contains("extraction.runner"), "{}", w.text);
        // Installed plist PATH that includes the runner's dir: fine.
        assert!(runner_job_path_check("claude", "/n/bin:/usr/bin", true, &present).is_none());
        // Absolute runner that exists: fine, whatever the PATH.
        assert!(runner_job_path_check("/n/bin/claude", DEFAULT_JOB_PATH, false, &present).is_none());
        // Absolute runner that does not exist: warn.
        assert!(runner_job_path_check("/n/gone/claude", DEFAULT_JOB_PATH, false, &present).is_some());
    }

    #[test]
    fn runner_warning_text_depends_on_whether_a_schedule_is_installed() {
        let none = |_: &Path| false;
        let a = runner_job_path_check("claude", DEFAULT_JOB_PATH, false, &none).unwrap().text;
        let b = runner_job_path_check("claude", "/usr/bin", true, &none).unwrap().text;
        assert_ne!(a, b);
    }
}
