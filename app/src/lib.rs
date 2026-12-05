//! The Vairë menu-bar app: a tray icon around the bundled `vaire` CLI.

pub mod cli;
pub mod commands;
pub mod config_edit;
pub mod menu;
pub mod prefs;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

use crate::cli::{Cli, SyncStart};
use crate::menu::{
    condition_target, keep_already_syncing, menu_model, poll_refresh, report_schedule_state,
    schedule_mismatch, window_target, with_already_syncing, Icon, MenuModel, ScheduleState,
};

const TRAY_ID: &str = "vaire";
const QUIT_ID: &str = "quit";
const SYNC_ID: &str = "sync";
const NOTES_ID: &str = "notes";
const SETTINGS_ID: &str = "settings";
const CHECKS_ID: &str = "checks";
const POLL: Duration = Duration::from_secs(5);

/// Shared by the menu handlers and the polling thread.
pub struct Shared {
    cli: Cli,
    state_dir: PathBuf,
    bundled: PathBuf,
    /// Set when Sync now found a run already going; cleared by `keep_already_syncing`.
    already_syncing: Mutex<Option<AlreadySyncing>>,
    schedule: Mutex<ScheduleState>,
}

struct AlreadySyncing {
    since: Instant,
    seen_running: bool,
}

pub(crate) fn mark_already_syncing(shared: &Shared) {
    *shared.already_syncing.lock().unwrap() = Some(AlreadySyncing {
        since: Instant::now(),
        seen_running: false,
    });
}

/// The config path override, for tests of the app against a scratch config. Debug builds only;
/// a release build never reads the variable.
pub fn config_override() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        override_from(std::env::var_os("VAIRE_MENUBAR_CONFIG"))
    } else {
        None
    }
}

fn override_from(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The config file the app reads and writes: the debug override, else vaire's default.
pub fn config_path() -> Option<PathBuf> {
    config_override().or_else(vaire::config::default_config_path)
}

/// Records what a status report says about the schedule.
pub(crate) fn apply_report(shared: &Shared, report: &vaire::status::StatusReport) {
    *shared.schedule.lock().unwrap() = report_schedule_state(
        report.config_ok,
        report.schedule.as_ref().map(|s| s.program.as_path()),
        &shared.bundled,
    );
}

/// Re-reads the installed schedule (after install, adopt, remove or an interval change) and
/// refreshes the tray. Blocks while `vaire status` runs.
pub(crate) fn recompute_schedule(app: &AppHandle, shared: &Arc<Shared>) {
    if let Ok(report) = shared.cli.status() {
        apply_report(shared, &report);
    }
    refresh(app, shared);
}

/// The installed program to ask about, when the schedule runs a different copy than `bundled`
/// and the person has not already said to keep that program.
pub(crate) fn schedule_prompt_program(
    installed: Option<&std::path::Path>,
    bundled: &std::path::Path,
    state_dir: &std::path::Path,
) -> Option<PathBuf> {
    let program = installed?;
    (schedule_mismatch(Some(program), bundled)
        && !prefs::schedule_prompt_declined(state_dir, program))
    .then(|| program.to_path_buf())
}

pub const DIFFERENT_COPY_TEXT: &str =
    "Vairë is syncing with a different copy of the program. Use this app's copy from now on?";

/// At launch: reads the schedule, refreshes the tray, and (once setup is complete) offers to
/// move a schedule that runs another copy of `vaire` to this app's bundled one. Runs off the
/// main thread; the dialog blocks it until answered.
fn check_schedule_at_launch(app: &AppHandle, shared: &Arc<Shared>) {
    let report = shared.cli.status().ok();
    if let Some(r) = &report {
        apply_report(shared, r);
    }
    refresh(app, shared);
    // No config yet means setup is open and will install the schedule itself.
    if config_path().is_none_or(|p| !p.exists()) {
        return;
    }
    let installed = report
        .as_ref()
        .and_then(|r| r.schedule.as_ref())
        .map(|s| s.program.as_path());
    let Some(program) = schedule_prompt_program(installed, &shared.bundled, &shared.state_dir)
    else {
        return;
    };
    let yes = app
        .dialog()
        .message(DIFFERENT_COPY_TEXT)
        .title("Vairë")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::YesNo)
        .blocking_show();
    if yes {
        let failure = match commands::install_blocking(app, shared) {
            Ok(out) if out.ok => None,
            Ok(out) if out.stderr_line.is_empty() => Some("the program failed".to_string()),
            Ok(out) => Some(out.stderr_line),
            Err(e) => Some(
                format!("{e:#}")
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            ),
        };
        if let Some(line) = failure {
            eprintln!("vaire-menubar: could not switch the schedule");
            let _ = app
                .dialog()
                .message(format!("Vairë could not switch the schedule: {line}"))
                .title("Vairë")
                .kind(MessageDialogKind::Error)
                .blocking_show();
        }
    } else if prefs::decline_schedule_prompt(&shared.state_dir, &program).is_err() {
        eprintln!("vaire-menubar: could not remember the choice");
    }
}

/// macOS: the app runs from a disk image or Gatekeeper's translocated copy, so a schedule or
/// login item pointing at it would break once the image is ejected or the copy is gone.
pub(crate) fn launched_from_ephemeral(exe: &std::path::Path) -> bool {
    cfg!(target_os = "macos") && vaire::schedule::ephemeral_app_path(exe)
}

/// Says to move the app, then quits. Runs off the main thread (the dialog blocks).
fn ask_to_move(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        app.dialog()
            .message(vaire::schedule::MOVE_TO_APPLICATIONS)
            .title("Vairë")
            .kind(MessageDialogKind::Warning)
            .blocking_show();
        app.exit(0);
    });
}

/// True when `gdbus call ... NameHasOwner` answered yes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn has_owner_reply(stdout: &str) -> bool {
    stdout.trim() == "(true,)"
}

/// Linux: whether anything shows StatusNotifier tray icons (stock GNOME does not, without the
/// AppIndicator extension, yet building the tray still succeeds). False when `gdbus` is missing.
#[cfg(target_os = "linux")]
fn tray_host_present() -> bool {
    let mut cmd = std::process::Command::new("gdbus");
    cmd.args([
        "call",
        "--session",
        "--dest",
        "org.freedesktop.DBus",
        "--object-path",
        "/org/freedesktop/DBus",
        "--method",
        "org.freedesktop.DBus.NameHasOwner",
        "org.kde.StatusNotifierWatcher",
    ])
    .stdin(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    cmd.output()
        .is_ok_and(|o| o.status.success() && has_owner_reply(&String::from_utf8_lossy(&o.stdout)))
}

/// Linux: the tray was built, but nothing may draw it; then the status window is shown.
/// Does nothing elsewhere.
fn status_window_without_tray_host(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    {
        let handle = app.clone();
        std::thread::spawn(move || {
            if !tray_host_present() {
                eprintln!("vaire-menubar: no tray host; showing the status window");
                let h = handle.clone();
                let _ = handle.run_on_main_thread(move || {
                    let _ = open_window(&h, "status", "Vairë", "status");
                });
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = app;
}

/// The name of an error's variant, never its message (messages can carry content).
fn error_kind(e: &dyn std::fmt::Debug) -> String {
    let text = format!("{e:?}");
    text.chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

/// Tray icons at 44 px (black on transparent; macOS draws them as template images and
/// scales them to the menu bar height). The 22 px files beside them are the 1x versions.
pub const TRAY_ICON: tauri::image::Image<'static> = tauri::include_image!("icons/tray@2x.png");
pub const TRAY_ICON_SYNCING: tauri::image::Image<'static> =
    tauri::include_image!("icons/tray-syncing@2x.png");
pub const TRAY_ICON_WARNING: tauri::image::Image<'static> =
    tauri::include_image!("icons/tray-warning@2x.png");

/// Shows the Status window: a second launch, or reopening the app from Finder or the Dock.
fn show_status(app: &AppHandle) {
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = open_window(&h, "status", "Vairë", "status");
    });
}

pub fn run() {
    let builder = tauri::Builder::default();
    // Registered first, so a second copy hands over before anything else starts.
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        show_status(app)
    }));
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::get_menu,
            commands::run_checks,
            commands::sync_now,
            commands::open_window,
            commands::read_config,
            commands::save_config,
            commands::account_full_name,
            commands::write_new_config,
            commands::sign_in,
            commands::install_google_client,
            commands::store_api_key,
            commands::claude_ready,
            commands::yogurt_installed,
            commands::git_kind,
            commands::install_schedule,
            commands::remove_schedule,
            commands::set_autostart,
            commands::adopt_schedule,
            commands::decline_schedule_prompt,
            commands::open_notes,
            commands::open_config_file,
            commands::open_logs_folder,
            commands::app_version,
            commands::autostart_enabled,
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let shared = Arc::new(shared_state());
            app.manage(shared.clone());
            // Run from the disk image (or a translocated copy): nothing set up now would last.
            if launched_from_ephemeral(&std::env::current_exe().unwrap_or_default()) {
                ask_to_move(app.app_handle());
                return Ok(());
            }
            if let Err(e) = build_tray(app.app_handle(), &shared) {
                // No tray (e.g. GNOME without the AppIndicator extension): the status window
                // is the app's face instead. It polls, so it stays current without a tray.
                eprintln!("vaire-menubar: no tray icon ({})", error_kind(&e));
                let _ = open_window(app.app_handle(), "status", "Vairë", "status");
            } else {
                status_window_without_tray_host(app.app_handle());
            }
            // AppImage: refresh the program copy at every launch.
            if let Err(e) = ensure_appimage_program(&shared.bundled) {
                eprintln!(
                    "vaire-menubar: cannot copy the program ({})",
                    error_kind(&e)
                );
            }
            // First run: no config file yet, so setup is the first thing the person sees.
            if config_path().is_some_and(|p| !p.exists()) {
                let _ = open_window(app.app_handle(), "setup", "Set up Vairë", "setup");
            }
            // The schedule check and the status-file watcher run with or without a tray.
            start_background(app.app_handle(), &shared);
            Ok(())
        })
        // A tray-only app: closing every window must not quit it.
        .build(tauri::generate_context!())
        .expect("error while building the Vairë menu app")
        .run(|_app, event| match event {
            tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } => api.prevent_exit(),
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => show_status(_app),
            _ => {}
        });
}

/// In an AppImage, puts a copy of the bundled `vaire` where the schedule can run it (the
/// mount is temporary). Does nothing elsewhere. `bundled` is where the copy belongs.
pub(crate) fn ensure_appimage_program(bundled: &std::path::Path) -> anyhow::Result<()> {
    if std::env::var_os("APPIMAGE").is_none_or(|a| a.is_empty()) {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let source = exe
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join(bundled.file_name().unwrap_or_default());
    cli::ensure_appimage_copy(&source, bundled)?;
    Ok(())
}

fn shared_state() -> Shared {
    let exe = std::env::current_exe().unwrap_or_default();
    let appimage = std::env::var_os("APPIMAGE");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let bundled = cli::sidecar_path(&exe, appimage.as_deref(), home.as_deref());
    let state_dir = vaire::sync::default_state_dir();
    Shared {
        cli: Cli::new_with_state_dir(bundled.clone(), state_dir.clone())
            .with_config(config_override()),
        state_dir,
        bundled,
        already_syncing: Mutex::new(None),
        schedule: Mutex::new(ScheduleState::Unknown),
    }
}

fn current_model(shared: &Shared) -> MenuModel {
    let now = chrono::Local::now().fixed_offset();
    let last = vaire::status::read_last_run(&shared.state_dir);
    let running = vaire::status::running_since(&shared.state_dir, now);
    let schedule = *shared.schedule.lock().unwrap();
    let model = menu_model(last.as_ref(), running, schedule, now);
    let mut already = shared.already_syncing.lock().unwrap();
    let keep = match already.as_mut() {
        Some(a) => keep_already_syncing(&mut a.seen_running, running.is_some(), a.since.elapsed()),
        None => false,
    };
    if !keep {
        *already = None;
    }
    if keep {
        with_already_syncing(model)
    } else {
        model
    }
}

fn build_menu(app: &AppHandle, model: &MenuModel) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    menu.append(&MenuItem::with_id(
        app,
        "status",
        &model.status_line,
        false,
        None::<&str>,
    )?)?;
    for (i, (text, _section)) in model.condition_lines.iter().enumerate() {
        // Clicking a condition opens Settings; the section id is looked up again on click.
        menu.append(&MenuItem::with_id(
            app,
            format!("cond-{i}"),
            text,
            true,
            None::<&str>,
        )?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(
        app,
        SYNC_ID,
        &model.sync_label,
        model.sync_enabled,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        NOTES_ID,
        "Open notes folder",
        true,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        SETTINGS_ID,
        "Settings…",
        true,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        CHECKS_ID,
        "Run checks…",
        true,
        None::<&str>,
    )?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(
        app,
        QUIT_ID,
        "Quit Vairë menu",
        true,
        None::<&str>,
    )?)?;
    Ok(menu)
}

/// Rebuilds the tray's menu and icon from the status files. Safe to call from any thread.
fn refresh(app: &AppHandle, shared: &Arc<Shared>) {
    let model = current_model(shared);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(tray) = handle.tray_by_id(TRAY_ID) else {
            return;
        };
        if let Ok(menu) = build_menu(&handle, &model) {
            let _ = tray.set_menu(Some(menu));
        }
        let icon = match model.icon {
            Icon::Normal => TRAY_ICON,
            Icon::Syncing => TRAY_ICON_SYNCING,
            Icon::Warning => TRAY_ICON_WARNING,
        };
        let _ = tray.set_icon_templated(Some(icon));
    });
}

fn mtime(path: PathBuf) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn build_tray(app: &AppHandle, shared: &Arc<Shared>) -> tauri::Result<()> {
    let model = current_model(shared);
    let menu = build_menu(app, &model)?;
    let click_shared = shared.clone();
    TrayIconBuilder::with_id(TRAY_ID)
        .icon_templated(TRAY_ICON)
        .tooltip("Vairë")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(move |app, event| on_menu_event(app, &click_shared, event.id().as_ref()))
        .build(app)?;

    Ok(())
}

/// Starts the threads that keep the app current: the schedule check, and a watcher that
/// refreshes when the status files change. Independent of the tray.
fn start_background(app: &AppHandle, shared: &Arc<Shared>) {
    // The schedule check runs the program, so keep it off the main thread.
    let (app2, shared2) = (app.clone(), shared.clone());
    std::thread::spawn(move || check_schedule_at_launch(&app2, &shared2));

    // Rebuild when the status files change (a scheduled run, or Sync now).
    let (app3, shared3) = (app.clone(), shared.clone());
    std::thread::spawn(move || {
        let stamp = |s: &Shared| {
            (
                mtime(s.state_dir.join(vaire::status::LAST_RUN_FILE)),
                mtime(s.state_dir.join(vaire::status::RUNNING_FILE)),
            )
        };
        let mut seen = stamp(&shared3);
        let mut tick = 0u64;
        loop {
            std::thread::sleep(POLL);
            tick = tick.wrapping_add(1);
            let now = stamp(&shared3);
            let waiting = shared3.already_syncing.lock().unwrap().is_some();
            if poll_refresh(now != seen, waiting, tick) {
                seen = now;
                refresh(&app3, &shared3);
            }
        }
    });
}

fn on_menu_event(app: &AppHandle, shared: &Arc<Shared>, id: &str) {
    match id {
        QUIT_ID => app.exit(0),
        SYNC_ID => {
            let (app, shared) = (app.clone(), shared.clone());
            std::thread::spawn(move || {
                if start_sync(&app, &shared).is_err() {
                    eprintln!("vaire-menubar: could not start a sync");
                }
            });
        }
        NOTES_ID => {
            let (app, shared) = (app.clone(), shared.clone());
            std::thread::spawn(move || {
                let _ = open_notes_folder(&app, &shared);
            });
        }
        SETTINGS_ID => {
            let _ = open_window(app, "settings", "Vairë Settings", "settings");
        }
        CHECKS_ID => {
            let _ = open_window(app, "checks", "Vairë checks", "checks");
        }
        other if other.starts_with("cond-") => {
            let target = other["cond-".len()..].parse::<usize>().ok().and_then(|i| {
                current_model(shared)
                    .condition_lines
                    .get(i)
                    .map(|(_, s)| condition_target(s))
            });
            if let Some((label, section)) = target {
                if let Ok((title, route)) = window_target(label, section) {
                    let _ = open_window(app, label, title, &route);
                }
            }
        }
        _ => {}
    }
}

/// Shows the window with this label, creating it on the UI route `#/<route>` if needed. A
/// window that is already open is sent to the route too (the page listens for `hashchange`).
/// Only call with fixed labels and routes: the route is placed in a script.
pub(crate) fn open_window(
    app: &AppHandle,
    label: &str,
    title: &str,
    route: &str,
) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(label) {
        // The route is JSON-quoted, never pasted into the script as raw text.
        let hash =
            serde_json::to_string(&format!("#/{route}")).map_err(|_| "cannot open the window")?;
        let _ = w.eval(format!("location.hash = {hash}"));
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    let url = WebviewUrl::App(format!("index.html#/{route}").into());
    // An accessory (menu-bar) app is not active when its menu is used, so a new window would
    // open behind the frontmost app without asking for focus.
    WebviewWindowBuilder::new(app, label, url)
        .title(title)
        .inner_size(480.0, 600.0)
        .focused(true)
        .build()
        .map(|w| {
            let _ = w.set_focus();
        })
        .map_err(|e| {
            eprintln!("vaire-menubar: cannot open a window ({})", error_kind(&e));
            "cannot open the window".to_string()
        })
}

/// Sync now: starts a run, or notes that one is already going. Blocks briefly.
pub(crate) fn start_sync(app: &AppHandle, shared: &Arc<Shared>) -> anyhow::Result<SyncStart> {
    let r = shared.cli.sync_now();
    if let Ok(SyncStart::AlreadyRunning) = r {
        mark_already_syncing(shared);
    }
    refresh(app, shared);
    r
}

/// Opens the notes folder in the system's file manager.
pub(crate) fn open_notes_folder(app: &AppHandle, shared: &Arc<Shared>) -> anyhow::Result<()> {
    let path = shared
        .cli
        .status()?
        .notes_path
        .ok_or_else(|| anyhow::anyhow!("no notes folder is set"))?;
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|_| anyhow::anyhow!("cannot open the notes folder"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn override_needs_a_value() {
        assert_eq!(override_from(None), None);
        assert_eq!(override_from(Some("".into())), None);
        assert_eq!(
            override_from(Some("/tmp/c.toml".into())),
            Some(PathBuf::from("/tmp/c.toml"))
        );
    }

    #[test]
    fn prompt_only_for_an_undeclined_different_program() {
        let dir = tempfile::tempdir().unwrap();
        let bundled = dir.path().join("app/vaire");
        let other = PathBuf::from("/home/sonia/.cargo/bin/vaire");
        let state = dir.path().join("state");
        assert_eq!(schedule_prompt_program(None, &bundled, &state), None);
        assert_eq!(
            schedule_prompt_program(Some(&bundled), &bundled, &state),
            None
        );
        assert_eq!(
            schedule_prompt_program(Some(&other), &bundled, &state),
            Some(other.clone())
        );
        prefs::decline_schedule_prompt(&state, &other).unwrap();
        assert_eq!(
            schedule_prompt_program(Some(&other), &bundled, &state),
            None
        );
        // A different program asks again.
        let older = PathBuf::from("/Applications/Old.app/vaire");
        assert_eq!(
            schedule_prompt_program(Some(&older), &bundled, &state),
            Some(older)
        );
    }

    #[test]
    fn ephemeral_launch_is_a_macos_disk_image_or_translocated_copy() {
        let dmg = Path::new("/Volumes/Vaire/Vaire.app/Contents/MacOS/vaire-menubar");
        let moved = Path::new("/Applications/Vaire.app/Contents/MacOS/vaire-menubar");
        assert_eq!(launched_from_ephemeral(dmg), cfg!(target_os = "macos"));
        assert!(!launched_from_ephemeral(moved));
    }

    #[test]
    fn name_has_owner_reply_parses() {
        assert!(has_owner_reply("(true,)\n"));
        assert!(!has_owner_reply("(false,)\n"));
        assert!(!has_owner_reply(""));
        assert!(!has_owner_reply(
            "Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown"
        ));
    }

    #[test]
    fn error_kind_drops_the_message() {
        #[derive(Debug)]
        #[allow(dead_code)]
        enum E {
            Os(String),
        }
        assert_eq!(error_kind(&E::Os("secret title".into())), "Os");
    }
}
