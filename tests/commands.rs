//! The user-facing commands that need no network: init, usage errors, doctor without a config.

use std::process::Command;

fn vaire() -> Command {
    Command::new(env!("CARGO_BIN_EXE_vaire"))
}

#[test]
fn init_writes_a_config_and_refuses_to_overwrite() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("sub/config.toml");
    let ok = vaire().args(["init", "--config", p.to_str().unwrap()]).output().unwrap();
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    let text = std::fs::read_to_string(&p).unwrap();
    // owner_name may be pre-filled from the account name, so only its presence is stable.
    assert!(text.contains("\nowner_name = \"") && text.contains("notes_folder = \"meetings\""));

    std::fs::write(&p, "mine").unwrap();
    let again = vaire().args(["init", "--config", p.to_str().unwrap()]).output().unwrap();
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("--force"));
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "mine");

    let forced = vaire().args(["init", "--force", "--config", p.to_str().unwrap()]).output().unwrap();
    assert!(forced.status.success());
    assert!(std::fs::read_to_string(&p).unwrap().contains("owner_name"));
}

#[test]
fn doctor_without_a_config_fails_with_one_line() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    let out = vaire().args(["doctor", "--config", p.to_str().unwrap()]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(stdout.starts_with("fail config: "), "{stdout}");
}

#[test]
fn bad_arguments_exit_2() {
    for args in [vec!["auth"], vec!["auth", "slack"], vec!["install-schedule", "--bogus"], vec!["doctor", "--nope"], vec!["init", "--config"]] {
        let out = vaire().args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("usage:"));
    }
}

#[test]
fn version_prints_the_crate_version() {
    for flag in ["--version", "-V"] {
        let out = vaire().arg(flag).output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("vaire {}\n", env!("CARGO_PKG_VERSION")));
    }
}

#[test]
fn auth_anthropic_rejects_a_bad_key_without_echoing_it() {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = vaire()
        .args(["auth", "anthropic"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"not-a-key-SECRET\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("SECRET"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
}
