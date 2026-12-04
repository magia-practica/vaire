//! The Vairë menu-bar app: a tray icon around the bundled `vaire` CLI.

pub mod cli;
pub mod config_edit;
pub mod menu;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

use crate::cli::{Cli, SyncStart};
use crate::menu::{menu_model, schedule_mismatch, with_already_syncing, Icon, MenuModel};

const TRAY_ID: &str = "vaire";
const QUIT_ID: &str = "quit";
const SYNC_ID: &str = "sync";
const NOTES_ID: &str = "notes";
const SETTINGS_ID: &str = "settings";
const CHECKS_ID: &str = "checks";
const POLL: Duration = Duration::from_secs(5);

/// Shared by the menu handlers and the polling thread.
struct Shared {
    cli: Cli,
    state_dir: PathBuf,
    bundled: PathBuf,
    /// Set when Sync now found a run already going; cleared when that run ends.
    already_syncing: Mutex<bool>,
    mismatch: Mutex<bool>,
}


/// Tray icons at 44 px (black on transparent; macOS draws them as template images and
/// scales them to the menu bar height). The 22 px files beside them are the 1x versions.
pub const TRAY_ICON: tauri::image::Image<'static> = tauri::include_image!("icons/tray@2x.png");
pub const TRAY_ICON_SYNCING: tauri::image::Image<'static> =
    tauri::include_image!("icons/tray-syncing@2x.png");
pub const TRAY_ICON_WARNING: tauri::image::Image<'static> =
    tauri::include_image!("icons/tray-warning@2x.png");

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let shared = Arc::new(shared_state());
            if build_tray(app.app_handle(), &shared).is_err() {
                // No tray (e.g. GNOME without the AppIndicator extension): the status window
                // is the app's face instead.
                open_window(app.app_handle(), "status", "Vairë", "status");
            }
            Ok(())
        })
        // A tray-only app: closing every window must not quit it.
        .build(tauri::generate_context!())
        .expect("error while building the Vairë menu app")
        .run(|_app, event| {
            if let tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                api.prevent_exit();
            }
        });
}

fn shared_state() -> Shared {
    let exe = std::env::current_exe().unwrap_or_default();
    let appimage = std::env::var_os("APPIMAGE");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let bundled = cli::sidecar_path(&exe, appimage.as_deref(), home.as_deref());
    let state_dir = vaire::sync::default_state_dir();
    Shared {
        cli: Cli::new_with_state_dir(bundled.clone(), state_dir.clone()),
        state_dir,
        bundled,
        already_syncing: Mutex::new(false),
        mismatch: Mutex::new(false),
    }
}

fn current_model(shared: &Shared) -> MenuModel {
    let now = chrono::Local::now().fixed_offset();
    let last = vaire::status::read_last_run(&shared.state_dir);
    let running = vaire::status::running_since(&shared.state_dir, now);
    let mismatch = *shared.mismatch.lock().unwrap();
    let model = menu_model(last.as_ref(), running, mismatch, now);
    let mut already = shared.already_syncing.lock().unwrap();
    if running.is_none() {
        *already = false;
    }
    if *already {
        with_already_syncing(model)
    } else {
        model
    }
}

fn build_menu(app: &AppHandle, model: &MenuModel) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    menu.append(&MenuItem::with_id(app, "status", &model.status_line, false, None::<&str>)?)?;
    for (i, (text, _section)) in model.condition_lines.iter().enumerate() {
        // Clicking a condition opens Settings; the section id is looked up again on click.
        menu.append(&MenuItem::with_id(app, format!("cond-{i}"), text, true, None::<&str>)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, SYNC_ID, &model.sync_label, model.sync_enabled, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, NOTES_ID, "Open notes folder", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, SETTINGS_ID, "Settings…", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, CHECKS_ID, "Run checks…", true, None::<&str>)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, QUIT_ID, "Quit Vairë menu", true, None::<&str>)?)?;
    Ok(menu)
}

/// Rebuilds the tray's menu and icon from the status files. Safe to call from any thread.
fn refresh(app: &AppHandle, shared: &Arc<Shared>) {
    let model = current_model(shared);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(tray) = handle.tray_by_id(TRAY_ID) else { return };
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

    // The schedule check runs the program, so keep it off the main thread.
    let (app2, shared2) = (app.clone(), shared.clone());
    std::thread::spawn(move || {
        if let Ok(report) = shared2.cli.status() {
            *shared2.mismatch.lock().unwrap() = schedule_mismatch(report.schedule.as_ref(), &shared2.bundled);
            refresh(&app2, &shared2);
        }
    });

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
        loop {
            std::thread::sleep(POLL);
            let now = stamp(&shared3);
            if now != seen {
                seen = now;
                refresh(&app3, &shared3);
            }
        }
    });
    Ok(())
}

fn on_menu_event(app: &AppHandle, shared: &Arc<Shared>, id: &str) {
    match id {
        QUIT_ID => app.exit(0),
        SYNC_ID => {
            let (app, shared) = (app.clone(), shared.clone());
            std::thread::spawn(move || {
                match shared.cli.sync_now() {
                    Ok(SyncStart::Started) => {}
                    Ok(SyncStart::AlreadyRunning) => *shared.already_syncing.lock().unwrap() = true,
                    Err(_) => eprintln!("vaire-menubar: could not start a sync"),
                }
                refresh(&app, &shared);
            });
        }
        NOTES_ID => {
            let (app, shared) = (app.clone(), shared.clone());
            std::thread::spawn(move || {
                if let Ok(report) = shared.cli.status() {
                    if let Some(path) = report.notes_path {
                        let _ = app.opener().open_path(path.to_string_lossy(), None::<&str>);
                    }
                }
            });
        }
        SETTINGS_ID => open_window(app, "settings", "Vairë Settings", "settings"),
        CHECKS_ID => open_window(app, "checks", "Vairë checks", "checks"),
        other if other.starts_with("cond-") => {
            let section = other["cond-".len()..]
                .parse::<usize>()
                .ok()
                .and_then(|i| current_model(shared).condition_lines.get(i).map(|(_, s)| *s));
            match section {
                Some("checks") => open_window(app, "checks", "Vairë checks", "checks"),
                Some(section) => open_window(app, "settings", "Vairë Settings", &format!("settings/{section}")),
                None => {}
            }
        }
        _ => {}
    }
}

/// Shows the window with this label, creating it on the UI route `#/<route>` if needed.
/// Task 11 (status, settings) and Task 14 (checks) fill in the pages.
fn open_window(app: &AppHandle, label: &str, title: &str, route: &str) {
    if let Some(w) = app.get_webview_window(label) {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let url = WebviewUrl::App(format!("index.html#/{route}").into());
    let _ = WebviewWindowBuilder::new(app, label, url).title(title).inner_size(480.0, 600.0).build();
}
