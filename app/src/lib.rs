//! The Vairë menu-bar app: a tray icon around the bundled `vaire` CLI.

#[allow(dead_code)]
pub mod cli;
#[allow(dead_code)]
pub mod config_edit;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{App, Manager};

const TRAY_ID: &str = "vaire";
const QUIT_ID: &str = "quit";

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
            build_tray(app)?;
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

fn build_tray(app: &mut App) -> tauri::Result<()> {
    let quit = MenuItem::with_id(app, QUIT_ID, "Quit Vairë menu", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&quit])?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon_templated(TRAY_ICON)
        .tooltip("Vairë")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| {
            if event.id() == QUIT_ID {
                app.exit(0);
            }
        })
        .build(app.app_handle())?;
    Ok(())
}
