//! The Tauri commands the windows call. Every command is `async`, runs its blocking work off
//! the UI thread, and reports errors as one line of text. Nothing here logs titles, content or
//! the API key.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_autostart::ManagerExt;
use vaire::doctor::Check;
use vaire::status::StatusReport;

use crate::cli::{self, CliOutput, SyncStart};
use crate::config_edit::{self, ConfigFields};
use crate::menu::{report_schedule_state, window_target, MenuModel, ScheduleState};
use crate::{apply_report, config_path, current_model, prefs, recompute_schedule, refresh, Shared};

type Sh<'a> = State<'a, Arc<Shared>>;

/// The check line as the windows get it: `{level, name, detail}`, as `vaire doctor --json`.
pub type CheckLine = Check;

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncNow {
    Started,
    AlreadyRunning,
}

fn one_line(e: &anyhow::Error) -> String {
    format!("{e:#}")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Runs `f` on the blocking pool; errors become one line of text.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|_| "the task stopped unexpectedly".to_string())?
        .map_err(|e| one_line(&e))
}

/// `vaire status --json` plus what the schedule runs compared with this app's copy, so the
/// windows never compare paths themselves.
#[derive(Serialize, Debug)]
pub struct StatusView {
    #[serde(flatten)]
    pub report: StatusReport,
    pub schedule_state: ScheduleState,
}

pub fn status_view(report: StatusReport, bundled: &Path) -> StatusView {
    let schedule_state = report_schedule_state(
        report.config_ok,
        report.schedule.as_ref().map(|s| s.program.as_path()),
        bundled,
    );
    StatusView {
        report,
        schedule_state,
    }
}

#[tauri::command]
pub async fn get_status(app: AppHandle, shared: Sh<'_>) -> Result<StatusView, String> {
    let shared = shared.inner().clone();
    blocking(move || {
        let report = shared.cli.status()?;
        apply_report(&shared, &report);
        refresh(&app, &shared);
        Ok(status_view(report, &shared.bundled))
    })
    .await
}

/// The tray's lines as data, for the Status window.
#[tauri::command]
pub async fn get_menu(shared: Sh<'_>) -> Result<MenuModel, String> {
    let shared = shared.inner().clone();
    blocking(move || Ok(current_model(&shared))).await
}

#[tauri::command]
pub async fn run_checks(shared: Sh<'_>) -> Result<Vec<CheckLine>, String> {
    let shared = shared.inner().clone();
    blocking(move || shared.cli.doctor()).await
}

#[tauri::command]
pub async fn sync_now(app: AppHandle, shared: Sh<'_>) -> Result<SyncNow, String> {
    let shared = shared.inner().clone();
    blocking(move || {
        Ok(match crate::start_sync(&app, &shared)? {
            SyncStart::Started => SyncNow::Started,
            SyncStart::AlreadyRunning => SyncNow::AlreadyRunning,
        })
    })
    .await
}

#[tauri::command]
pub async fn open_window(
    app: AppHandle,
    label: String,
    section: Option<String>,
) -> Result<(), String> {
    let (title, route) = window_target(&label, section.as_deref())?;
    // Window creation must happen on the main thread.
    let (tx, rx) = tauri::async_runtime::channel::<Result<(), String>>(1);
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.try_send(crate::open_window(&handle, &label, title, &route));
    })
    .map_err(|_| "cannot open the window".to_string())?;
    let mut rx = rx;
    rx.recv()
        .await
        .unwrap_or_else(|| Err("cannot open the window".to_string()))
}

#[tauri::command]
pub async fn read_config() -> Result<Option<ConfigFields>, String> {
    blocking(|| read_fields(&config_path().ok_or_else(|| anyhow!("no config location"))?)).await
}

fn read_fields(path: &Path) -> Result<Option<ConfigFields>> {
    if !path.exists() {
        return Ok(None);
    }
    let cfg = vaire::config::load_config(path).map_err(|e| anyhow!("{e}"))?;
    Ok(Some(config_edit::fields_from(&cfg)))
}

/// Writes `fields` into the config at `path` (creating it from the template when missing).
/// Returns whether the schedule interval changed from what the file said before.
pub fn save_fields(path: &Path, fields: &ConfigFields) -> Result<bool> {
    let old = vaire::config::load_config(path)
        .ok()
        .map(|c| c.schedule.interval_minutes);
    let text = match std::fs::read_to_string(path) {
        Ok(text) => config_edit::apply_fields(&text, fields)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => config_edit::new_config(fields)?,
        Err(_) => return Err(anyhow!("cannot read config.toml")),
    };
    config_edit::save_validated(path, &text)?;
    Ok(matches!((old, fields.interval_minutes), (Some(o), Some(n)) if o != n))
}

/// What changing the schedule interval does to the installed schedule.
#[derive(Debug, PartialEq, Eq)]
pub enum IntervalAction {
    /// The schedule runs this app's copy: rewrite it with the new interval.
    Reinstall,
    /// No schedule is installed (it was removed): the interval applies when one is installed.
    NoSchedule,
    /// The schedule runs another copy (the person declined to switch): leave it alone.
    OtherCopy,
}

pub fn interval_action(installed: Option<&Path>, bundled: &Path) -> IntervalAction {
    // The config was just saved, so it loads.
    match report_schedule_state(true, installed, bundled) {
        ScheduleState::NotInstalled | ScheduleState::Unknown => IntervalAction::NoSchedule,
        ScheduleState::OtherCopy => IntervalAction::OtherCopy,
        ScheduleState::ThisCopy => IntervalAction::Reinstall,
    }
}

/// What saving did beyond writing the file.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct SaveOutcome {
    /// Set when the new interval was saved but not applied to the schedule.
    pub note: Option<String>,
    /// The schedule was rewritten with the new interval (so setup need not install it again).
    pub schedule_installed: bool,
}

/// The outcome for what was done to the schedule: `None` when the interval did not change;
/// `Reinstall` only once the reinstall succeeded.
pub fn save_outcome(action: Option<IntervalAction>) -> SaveOutcome {
    let note = |s: &str| SaveOutcome {
        note: Some(s.to_string()),
        schedule_installed: false,
    };
    match action {
        None => SaveOutcome {
            note: None,
            schedule_installed: false,
        },
        Some(IntervalAction::Reinstall) => SaveOutcome {
            note: None,
            schedule_installed: true,
        },
        Some(IntervalAction::NoSchedule) => {
            note("Saved. The new interval applies when you turn on syncing.")
        }
        Some(IntervalAction::OtherCopy) => note(
            "Saved. The schedule runs another copy of the program, so the new interval applies when you use this app's copy.",
        ),
    }
}

/// Saves the config, reinstalling this app's schedule when the interval changed.
#[tauri::command]
pub async fn save_config(
    app: AppHandle,
    shared: Sh<'_>,
    fields: ConfigFields,
) -> Result<SaveOutcome, String> {
    let shared = shared.inner().clone();
    blocking(move || {
        let path = config_path().ok_or_else(|| anyhow!("no config location"))?;
        let interval_changed = save_fields(&path, &fields)?;
        if !interval_changed {
            return Ok(save_outcome(None));
        }
        let report = shared
            .cli
            .status()
            .map_err(|_| anyhow!("Saved, but the schedule could not be checked"))?;
        let installed = report.schedule.as_ref().map(|s| s.program.as_path());
        let action = interval_action(installed, &shared.bundled);
        if action == IntervalAction::Reinstall {
            let out = shared.cli.run_with_config(&["install-schedule"], None)?;
            recompute_schedule(&app, &shared);
            if !out.ok {
                return Err(anyhow!(
                    "Saved, but the schedule was not updated: {}",
                    failure(&out)
                ));
            }
        }
        Ok(save_outcome(Some(action)))
    })
    .await
}

fn failure(out: &CliOutput) -> String {
    if out.stderr_line.is_empty() {
        "the program failed".to_string()
    } else {
        out.stderr_line.clone()
    }
}

/// The account's full name for prefilling step 1 (macOS only; empty elsewhere).
#[tauri::command]
pub async fn account_full_name() -> Result<Option<String>, String> {
    blocking(|| Ok(vaire::init::account_full_name())).await
}

/// Writes the first-run config: the template with `fields` applied and the system time zone,
/// validated by `vaire` before it replaces anything. Safe to repeat (going back and forward).
pub fn write_setup_config(path: &Path, fields: &ConfigFields, timezone: &str) -> Result<()> {
    let mut fields = fields.clone();
    fields.timezone = Some(timezone.to_string());
    save_fields(path, &fields).map(|_| ())
}

/// Step 7: makes sure the bundled program is where the schedule will point (AppImage), then
/// writes the config.
#[tauri::command]
pub async fn write_new_config(shared: Sh<'_>, fields: ConfigFields) -> Result<(), String> {
    let shared = shared.inner().clone();
    blocking(move || {
        crate::ensure_appimage_program(&shared.bundled)?;
        let path = config_path().ok_or_else(|| anyhow!("no config location"))?;
        write_setup_config(&path, &fields, &config_edit::system_timezone())
    })
    .await
}

/// The event that carries a sign-in link to the windows, in case the browser did not open.
pub const SIGN_IN_URL_EVENT: &str = "sign-in-url";

/// Sends the windows the sign-in link `vaire auth` printed (only that line, never other output).
fn send_url(app: &AppHandle) -> impl FnMut(&str) + '_ {
    move |url| {
        let _ = app.emit(SIGN_IN_URL_EVENT, url);
    }
}

#[tauri::command]
pub async fn sign_in(app: AppHandle, shared: Sh<'_>, service: String) -> Result<CliOutput, String> {
    let shared = shared.inner().clone();
    blocking(move || match service.as_str() {
        "granola" => shared
            .cli
            .run_streaming(&["auth", "granola"], send_url(&app)),
        "google" => shared
            .cli
            .run_streaming_with_config(&["auth", "google"], send_url(&app)),
        "calendar" => shared.cli.run(&["auth", "calendar"], None),
        _ => Err(anyhow!("unknown service")),
    })
    .await
}

/// Saves the Google client file and signs in with it.
#[tauri::command]
pub async fn install_google_client(
    app: AppHandle,
    shared: Sh<'_>,
    path: PathBuf,
) -> Result<CliOutput, String> {
    let shared = shared.inner().clone();
    blocking(move || {
        let path = path.to_string_lossy().into_owned();
        shared
            .cli
            .run_streaming_with_config(&["auth", "google", "--client-file", &path], send_url(&app))
    })
    .await
}

/// Hands the key to `vaire auth anthropic` on stdin and drops it. It is never logged, and the
/// output that comes back has the key scrubbed from it.
#[tauri::command]
pub async fn store_api_key(shared: Sh<'_>, key: String) -> Result<CliOutput, String> {
    let shared = shared.inner().clone();
    blocking(move || {
        let out = shared.cli.run(&["auth", "anthropic"], Some(&key));
        let out = out.map(|o| scrub(o, &key));
        drop(key);
        out
    })
    .await
}

/// Removes `secret` from the text of `out`.
fn scrub(mut out: CliOutput, secret: &str) -> CliOutput {
    let secret = secret.trim();
    if !secret.is_empty() {
        out.stdout = out.stdout.replace(secret, "[removed]");
        out.stderr_line = out.stderr_line.replace(secret, "[removed]");
    }
    out
}

/// Where `claude` is looked for: the person's PATH, then the folders a scheduled run searches
/// (a Dock-launched app has only a minimal PATH, so the same list as the schedule is used).
pub fn claude_search_path(home: Option<&Path>, path_var: Option<OsString>) -> OsString {
    let mut dirs: Vec<PathBuf> = path_var
        .as_deref()
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    if !cfg!(windows) {
        if let Some(home) = home {
            dirs.extend(std::env::split_paths(&vaire::schedule::launchd_path_env(
                home,
            )));
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

/// True when `claude --version` runs (and exits 0) with `path` as its search path.
pub fn claude_ready_on(path: &std::ffi::OsStr) -> bool {
    match vaire::schedule::resolve_runner("claude", Some(path), &|p| p.is_file()) {
        Some(program) => cli::probe(
            &program,
            &["--version"],
            Some(path),
            Duration::from_secs(10),
        ),
        None => false,
    }
}

#[tauri::command]
pub async fn claude_ready() -> Result<bool, String> {
    blocking(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Ok(claude_ready_on(&claude_search_path(
            home.as_deref(),
            std::env::var_os("PATH"),
        )))
    })
    .await
}

#[tauri::command]
pub async fn yogurt_installed() -> Result<bool, String> {
    blocking(|| {
        if let Some(cfg) = config_path().and_then(|p| vaire::config::load_config(&p).ok()) {
            return Ok(vaire::sync::yogurt_program(&cfg).is_some());
        }
        // No config yet: the default location, then PATH.
        let default = vaire::sources::yogurt::default_mcp_path().is_some_and(|p| p.is_file());
        let exe = if cfg!(windows) {
            "yogurt-mcp.exe"
        } else {
            "yogurt-mcp"
        };
        let on_path = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file()));
        Ok(default || on_path)
    })
    .await
}

/// True when `path` or a folder above it has a `.git` (a folder, or a worktree's file).
pub fn has_git_above(path: &Path) -> bool {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    path.ancestors().any(|a| a.join(".git").exists())
}

/// `remote` (a repository with a remote), `local` (a repository without) or `none`.
pub fn git_kind_of(path: &Path) -> &'static str {
    // No repository anywhere: answer without running git, which on a Mac without the Command
    // Line Tools would pop up an offer to install them.
    if !has_git_above(path) {
        return "none";
    }
    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        cmd.args(args)
            .current_dir(path)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        cli::no_window(&mut cmd)
            .output()
            .ok()
            .filter(|o| o.status.success())
    };
    let Some(top) = git(&["rev-parse", "--show-toplevel"]) else {
        return "none";
    };
    // A folder inside some other repository is not itself a repository.
    let top = PathBuf::from(String::from_utf8_lossy(&top.stdout).trim());
    match (top.canonicalize(), path.canonicalize()) {
        (Ok(a), Ok(b)) if a == b => {}
        _ => return "none",
    }
    match git(&["remote"]) {
        Some(o) if !o.stdout.iter().all(u8::is_ascii_whitespace) => "remote",
        _ => "local",
    }
}

#[tauri::command]
pub async fn git_kind(path: PathBuf) -> Result<String, String> {
    blocking(move || Ok(git_kind_of(&path).to_string())).await
}

/// Writes the schedule with this app's bundled program and re-reads it. Blocks.
pub(crate) fn install_blocking(app: &AppHandle, shared: &Arc<Shared>) -> Result<CliOutput> {
    let out = shared.cli.run_with_config(&["install-schedule"], None)?;
    recompute_schedule(app, shared);
    Ok(out)
}

async fn install(app: AppHandle, shared: Arc<Shared>) -> Result<CliOutput, String> {
    blocking(move || install_blocking(&app, &shared)).await
}

#[tauri::command]
pub async fn install_schedule(app: AppHandle, shared: Sh<'_>) -> Result<CliOutput, String> {
    install(app, shared.inner().clone()).await
}

/// Switches the schedule to this app's bundled program (the same command: it writes the job
/// with the program that runs it).
#[tauri::command]
pub async fn adopt_schedule(app: AppHandle, shared: Sh<'_>) -> Result<CliOutput, String> {
    install(app, shared.inner().clone()).await
}

#[tauri::command]
pub async fn remove_schedule(app: AppHandle, shared: Sh<'_>) -> Result<CliOutput, String> {
    let shared = shared.inner().clone();
    blocking(move || {
        let out = shared
            .cli
            .run_with_config(&["install-schedule", "--uninstall"], None)?;
        // Autostart is this app's own login item; it goes with the schedule.
        let _ = app.autolaunch().disable();
        recompute_schedule(&app, &shared);
        Ok(out)
    })
    .await
}

#[tauri::command]
pub async fn set_autostart(app: AppHandle, on: bool) -> Result<(), String> {
    blocking(move || {
        if on && crate::launched_from_ephemeral(&std::env::current_exe()?) {
            return Err(anyhow!(vaire::schedule::MOVE_TO_APPLICATIONS));
        }
        let launch = app.autolaunch();
        let r = if on {
            launch.enable()
        } else {
            launch.disable()
        };
        r.map_err(|_| anyhow!("cannot change the login item"))
    })
    .await
}

/// Remembers that the person chose to keep `program`, the schedule's program shown in the prompt.
#[tauri::command]
pub async fn decline_schedule_prompt(shared: Sh<'_>, program: PathBuf) -> Result<(), String> {
    let shared = shared.inner().clone();
    blocking(move || prefs::decline_schedule_prompt(&shared.state_dir, &program)).await
}

#[tauri::command]
pub async fn open_notes(app: AppHandle, shared: Sh<'_>) -> Result<(), String> {
    let shared = shared.inner().clone();
    blocking(move || crate::open_notes_folder(&app, &shared)).await
}

/// Opens `config.toml` in the person's editor (the system's default for the file).
#[tauri::command]
pub async fn open_config_file(app: AppHandle) -> Result<(), String> {
    blocking(move || {
        let path = config_path()
            .filter(|p| p.exists())
            .ok_or_else(|| anyhow!("there is no config file yet"))?;
        open_path(&app, &path, "the config file")
    })
    .await
}

/// Opens the log folder, creating it if nothing has logged yet.
#[tauri::command]
pub async fn open_logs_folder(app: AppHandle) -> Result<(), String> {
    blocking(move || {
        let dir = vaire::logging::log_dir().ok_or_else(|| anyhow!("no log folder location"))?;
        std::fs::create_dir_all(&dir).map_err(|_| anyhow!("cannot create the log folder"))?;
        open_path(&app, &dir, "the log folder")
    })
    .await
}

fn open_path(app: &AppHandle, path: &Path, what: &str) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|_| anyhow!("cannot open {what}"))
}

#[tauri::command]
pub fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
pub async fn autostart_enabled(app: AppHandle) -> Result<bool, String> {
    blocking(move || {
        app.autolaunch()
            .is_enabled()
            .map_err(|_| anyhow!("cannot read the login item"))
    })
    .await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &Path, name: &str, body: &str) {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn fields(interval: Option<u32>) -> ConfigFields {
        ConfigFields {
            owner_name: Some("Sonia Marmeladova".into()),
            owner_emails: Some(vec!["sonia.marmeladova@example.com".into()]),
            notes_repo_path: Some(PathBuf::from("/tmp/notes")),
            interval_minutes: interval,
            ..Default::default()
        }
    }

    #[test]
    fn setup_config_loads_back_with_notes_path_and_sources_off() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("Notes ë");
        std::fs::create_dir_all(&notes).unwrap();
        let p = dir.path().join("vaire/config.toml");
        let f = ConfigFields {
            owner_name: Some("Rodion Raskolnikov".into()),
            owner_emails: Some(vec!["rodion.raskolnikov@example.com".into()]),
            notes_repo_path: Some(notes.clone()),
            calendar_provider: Some("google".into()),
            granola: Some(false),
            gemini: Some(false),
            yogurt: Some(false),
            claude_meetings: Some(false),
            extraction_mode: Some("off".into()),
            ..Default::default()
        };
        write_setup_config(&p, &f, "Europe/Lisbon").unwrap();
        // Going back and forward writes again without trouble.
        write_setup_config(&p, &f, "Europe/Lisbon").unwrap();
        let cfg = vaire::config::load_config(&p).unwrap();
        assert_eq!(cfg.notes_repo_path, notes);
        assert_eq!(cfg.timezone.name(), "Europe/Lisbon");
        assert_eq!(cfg.owner_emails, vec!["rodion.raskolnikov@example.com"]);
        assert!(!cfg.sources.granola.enabled && !cfg.sources.gemini.enabled);
        assert!(!cfg.sources.yogurt.enabled && !cfg.sources.claude_meetings.enabled);
        assert_eq!(cfg.schedule.interval_minutes, 60);
    }

    #[test]
    fn interval_change_reinstalls_only_this_apps_schedule() {
        let bundled = Path::new("/nonexistent/Vaire.app/vaire");
        assert_eq!(interval_action(None, bundled), IntervalAction::NoSchedule);
        assert_eq!(
            interval_action(Some(Path::new("/nonexistent/.cargo/bin/vaire")), bundled),
            IntervalAction::OtherCopy
        );
        assert_eq!(
            interval_action(Some(bundled), bundled),
            IntervalAction::Reinstall
        );
    }

    #[test]
    fn status_view_adds_the_schedule_state() {
        let bundled = Path::new("/nonexistent/Vaire.app/vaire");
        let report = StatusReport {
            app_version: "0.1.0".into(),
            config_path: None,
            config_ok: true,
            config_error: None,
            notes_path: None,
            last_run: None,
            running_since: None,
            schedule: Some(vaire::schedule::InstalledSchedule {
                program: PathBuf::from("/nonexistent/.cargo/bin/vaire"),
                interval_minutes: Some(60),
            }),
        };
        let v = serde_json::to_value(status_view(report.clone(), bundled)).unwrap();
        // The report's own fields stay at the top level, beside the state.
        assert_eq!(v["schedule_state"], "other_copy");
        assert_eq!(v["config_ok"], true);
        assert_eq!(v["schedule"]["program"], "/nonexistent/.cargo/bin/vaire");
        let none = StatusReport {
            schedule: None,
            ..report
        };
        let v = serde_json::to_value(status_view(none, bundled)).unwrap();
        assert_eq!(v["schedule_state"], "not_installed");
    }

    #[test]
    fn save_outcome_says_whether_the_schedule_was_rewritten() {
        let r = save_outcome(Some(IntervalAction::Reinstall));
        assert!(r.schedule_installed && r.note.is_none());
        let r = save_outcome(None);
        assert!(!r.schedule_installed && r.note.is_none());
        for a in [IntervalAction::NoSchedule, IntervalAction::OtherCopy] {
            let r = save_outcome(Some(a));
            assert!(!r.schedule_installed && r.note.is_some());
        }
    }

    #[test]
    fn save_fields_reports_interval_changes_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("vaire/config.toml");
        // First write creates the file; nothing to compare against.
        assert!(!save_fields(&p, &fields(Some(60))).unwrap());
        assert!(!save_fields(&p, &fields(Some(60))).unwrap());
        assert!(!save_fields(&p, &fields(None)).unwrap());
        assert!(save_fields(&p, &fields(Some(30))).unwrap());
        assert_eq!(read_fields(&p).unwrap().unwrap().interval_minutes, Some(30));
        // A bad interval is rejected and the file keeps its value.
        assert!(save_fields(&p, &fields(Some(7))).is_err());
        assert_eq!(read_fields(&p).unwrap().unwrap().interval_minutes, Some(30));
        assert_eq!(read_fields(&dir.path().join("missing.toml")).unwrap(), None);
    }

    #[test]
    fn claude_is_found_beyond_the_minimal_gui_path() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        script(&bin, "claude", "exit 0");
        // The GUI's PATH knows nothing of ~/.local/bin; the schedule's list does.
        let path = claude_search_path(Some(home.path()), Some("/usr/bin:/bin".into()));
        assert!(claude_ready_on(&path));
        script(&bin, "claude", "exit 3");
        assert!(!claude_ready_on(&path));
        std::fs::remove_file(bin.join("claude")).unwrap();
        assert!(!claude_ready_on(&path));
    }

    #[test]
    fn scrub_removes_the_key_from_output() {
        let out = CliOutput {
            ok: false,
            stdout: "bad key sk-ant-example".into(),
            stderr_line: "sk-ant-example rejected".into(),
        };
        let s = scrub(out, "sk-ant-example\n");
        assert_eq!(s.stdout, "bad key [removed]");
        assert_eq!(s.stderr_line, "[removed] rejected");
    }

    #[test]
    fn git_is_looked_for_in_the_folder_and_its_parents() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("Notes ë/sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(!has_git_above(&sub));
        assert!(!has_git_above(&dir.path().join("absent")));
        std::fs::create_dir_all(dir.path().join("Notes ë/.git")).unwrap();
        assert!(has_git_above(&sub));
        assert!(has_git_above(&dir.path().join("Notes ë")));
    }

    #[test]
    fn git_kind_tells_remote_local_and_none() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("notes ë");
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(git_kind_of(&root), "none");
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap()
                .status
                .success())
        };
        git(&["init", "-q"]);
        assert_eq!(git_kind_of(&root), "local");
        git(&["remote", "add", "origin", "https://example.com/notes.git"]);
        assert_eq!(git_kind_of(&root), "remote");
        // A subfolder of that repository is not a repository of its own.
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(git_kind_of(&sub), "none");
        assert_eq!(git_kind_of(&dir.path().join("absent")), "none");
    }
}
