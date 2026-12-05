// No console window on Windows in release builds; the bundled `vaire` CLI stays a console binary.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    vaire_menubar::run()
}
