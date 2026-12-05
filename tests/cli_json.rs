//! The built binary's JSON modes, run for real.

use std::process::Command;

#[test]
fn status_json_exits_zero_with_a_missing_config() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let missing = dir.path().join("missing.toml");
    let out = Command::new(env!("CARGO_BIN_EXE_vaire"))
        .args(["status", "--json", "--config"])
        .arg(&missing)
        .env("XDG_STATE_HOME", dir.path().join("state"))
        .env("LOCALAPPDATA", dir.path().join("state"))
        .env("HOME", &home)
        .env("APPDATA", &home)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["config_ok"], false);
    assert!(v["config_error"].is_string());
    assert!(v["last_run"].is_null());
}
