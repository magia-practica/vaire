//! Finds and runs the bundled `vaire` program. Nothing it prints is logged or kept beyond
//! the last stderr line, which callers may show.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use vaire::doctor::Check;
use vaire::status::StatusReport;

const PROGRAM: &str = if cfg!(windows) { "vaire.exe" } else { "vaire" };

/// Where the bundled `vaire` lives: beside the GUI binary, or, in an AppImage (whose mount is
/// read-only and temporary), a copy under `home/.local/share/vaire/bin`.
pub fn sidecar_path(current_exe: &Path, appimage: Option<&OsStr>, home: Option<&Path>) -> PathBuf {
    if appimage.is_some_and(|a| !a.is_empty()) {
        if let Some(home) = home {
            return home.join(".local/share/vaire/bin").join(PROGRAM);
        }
    }
    current_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(PROGRAM)
}

/// Copies `bundled` to `dest` when `dest` is missing or differs. Returns whether it copied.
pub fn ensure_appimage_copy(bundled: &Path, dest: &Path) -> Result<bool> {
    let bytes =
        std::fs::read(bundled).with_context(|| format!("cannot read {}", bundled.display()))?;
    if std::fs::read(dest).is_ok_and(|existing| existing == bytes) {
        return Ok(false);
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    // Write beside, then rename, so a running copy is never truncated.
    let tmp = dest.with_extension("tmp");
    std::fs::write(&tmp, &bytes).with_context(|| format!("cannot write {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, dest).with_context(|| format!("cannot replace {}", dest.display()))?;
    Ok(true)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CliOutput {
    pub ok: bool,
    pub stdout: String,
    /// The last non-empty stderr line, nothing more.
    pub stderr_line: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStart {
    Started,
    AlreadyRunning,
}

#[derive(Debug, Clone)]
pub struct Cli {
    program: PathBuf,
    /// Arguments placed before every call (tests run a script through `/bin/sh`).
    prefix: Vec<OsString>,
    state_dir: PathBuf,
    /// Passed as `--config PATH` to the subcommands that take it (debug builds only; see
    /// `config_override` in lib.rs).
    config: Option<PathBuf>,
}

/// Variables an AppImage's launcher sets for the GUI's own libraries; passed on, they can break
/// the `vaire` program and whatever it runs (git, claude).
const APPIMAGE_VARS: &[&str] = &[
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "PYTHONHOME",
    "PYTHONPATH",
    "PERLLIB",
    "QT_PLUGIN_PATH",
];
const APPIMAGE_PREFIXES: &[&str] = &["GIO_", "GDK_PIXBUF_", "GTK_"];

/// Of the variable names `names`, the ones to remove from a child started inside an AppImage.
pub fn appimage_env_to_remove(names: impl Iterator<Item = OsString>) -> Vec<OsString> {
    names
        .filter(|n| {
            let n = n.to_string_lossy();
            APPIMAGE_VARS.contains(&n.as_ref())
                || APPIMAGE_PREFIXES.iter().any(|p| n.starts_with(p))
        })
        .collect()
}

/// The sign-in link in a line of `vaire auth` output: a line that is just an `https://` URL.
pub fn sign_in_url(line: &str) -> Option<&str> {
    let line = line.trim();
    (line.starts_with("https://") && !line.contains(char::is_whitespace)).then_some(line)
}

/// The last non-empty line of `stderr`, trimmed.
fn last_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Keeps Windows from flashing a console for a spawned program. Every spawn goes through here.
pub fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Runs `program args` with no input and output discarded; true when it exits 0 within `limit`.
pub fn probe(
    program: &Path,
    args: &[&str],
    path_env: Option<&OsStr>,
    limit: std::time::Duration,
) -> bool {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(p) = path_env {
        cmd.env("PATH", p);
    }
    let Ok(mut child) = no_window(&mut cmd).spawn() else {
        return false;
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < limit => {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

impl Cli {
    pub fn new(program: PathBuf) -> Cli {
        Cli::new_with_state_dir(program, vaire::sync::default_state_dir())
    }

    pub fn new_with_state_dir(program: PathBuf, state_dir: PathBuf) -> Cli {
        Cli {
            program,
            prefix: Vec::new(),
            state_dir,
            config: None,
        }
    }

    /// Passes `--config PATH` to `status`, `sync`, `install-schedule` and `auth google`.
    pub fn with_config(mut self, config: Option<PathBuf>) -> Cli {
        self.config = config;
        self
    }

    /// `args` with `--config PATH` appended when a config path is set.
    fn with_config_args(&self, args: &[&str]) -> Vec<OsString> {
        let mut v: Vec<OsString> = args.iter().map(OsString::from).collect();
        if let Some(c) = &self.config {
            v.push("--config".into());
            v.push(c.clone().into_os_string());
        }
        v
    }

    /// The one place a `vaire` process is built, so Windows never flashes a console.
    fn command<S: AsRef<OsStr>>(&self, args: &[S]) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.prefix).args(args);
        if std::env::var_os("APPIMAGE").is_some_and(|a| !a.is_empty()) {
            for name in appimage_env_to_remove(std::env::vars_os().map(|(k, _)| k)) {
                cmd.env_remove(name);
            }
        }
        no_window(&mut cmd);
        cmd
    }

    /// Like `run`, with `--config PATH` added when one is set.
    pub fn run_with_config(&self, args: &[&str], stdin: Option<&str>) -> Result<CliOutput> {
        self.run(&self.with_config_args(args), stdin)
    }

    pub fn run<S: AsRef<OsStr>>(&self, args: &[S], stdin: Option<&str>) -> Result<CliOutput> {
        let mut cmd = self.command(args);
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd.spawn().context("cannot start vaire")?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            // A program that exits without reading closes the pipe; its exit status tells the story.
            let _ = pipe.write_all(text.as_bytes());
        }
        let out = child.wait_with_output().context("cannot wait for vaire")?;
        Ok(CliOutput {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr_line: last_line(&out.stderr),
        })
    }

    /// Like `run_with_config`, for sign-ins that wait on a browser: reads stdout as it comes and
    /// hands `on_url` the first sign-in link it prints (see `sign_in_url`), nothing else.
    pub fn run_streaming_with_config(
        &self,
        args: &[&str],
        on_url: impl FnMut(&str),
    ) -> Result<CliOutput> {
        self.run_streaming(&self.with_config_args(args), on_url)
    }

    pub fn run_streaming<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        mut on_url: impl FnMut(&str),
    ) -> Result<CliOutput> {
        let mut cmd = self.command(args);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().context("cannot start vaire")?;
        // Read stderr on the side so a full pipe cannot stall the program.
        let mut err_pipe = child.stderr.take();
        let err = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(p) = err_pipe.as_mut() {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        });
        let mut stdout = Vec::new();
        let mut sent = false;
        if let Some(pipe) = child.stdout.take() {
            let mut reader = BufReader::new(pipe);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                if !sent {
                    if let Some(url) = sign_in_url(&String::from_utf8_lossy(&line)) {
                        on_url(url);
                        sent = true;
                    }
                }
                stdout.append(&mut line);
            }
        }
        let status = child.wait().context("cannot wait for vaire")?;
        let stderr = err.join().unwrap_or_default();
        Ok(CliOutput {
            ok: status.success(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr_line: last_line(&stderr),
        })
    }

    pub fn status(&self) -> Result<StatusReport> {
        let out = self.run_with_config(&["status", "--json"], None)?;
        if !out.ok {
            return Err(anyhow!(failure_text("status", &out)));
        }
        serde_json::from_str(&out.stdout).context("vaire status gave output the app cannot read")
    }

    /// Exit 1 with JSON lines is a normal result (some check failed); exit 1 with no lines is an error.
    pub fn doctor(&self) -> Result<Vec<Check>> {
        let out = self.run_with_config(&["doctor", "--json"], None)?;
        let mut checks = Vec::new();
        for line in out.stdout.lines().filter(|l| !l.trim().is_empty()) {
            checks.push(
                serde_json::from_str::<Check>(line)
                    .context("vaire doctor gave output the app cannot read")?,
            );
        }
        if checks.is_empty() && !out.ok {
            return Err(anyhow!(failure_text("doctor", &out)));
        }
        Ok(checks)
    }

    /// Starts `vaire sync` detached, unless a run (scheduled or not) is already going.
    pub fn sync_now(&self) -> Result<SyncStart> {
        let now = chrono::Local::now().fixed_offset();
        if vaire::status::running_since(&self.state_dir, now).is_some() {
            return Ok(SyncStart::AlreadyRunning);
        }
        let mut cmd = self.command(&self.with_config_args(&["sync"]));
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().context("cannot start vaire sync")?;
        // Reap it when it ends; the GUI learns the result from the status files.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(SyncStart::Started)
    }
}

fn failure_text(what: &str, out: &CliOutput) -> String {
    if out.stderr_line.is_empty() {
        format!("vaire {what} failed")
    } else {
        out.stderr_line.clone()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use chrono::Local;

    const FAKE: &str = r#"case "$1" in
  doctor)
    echo '{"level":"ok","name":"config","detail":"loads"}'
    echo '{"level":"fail","name":"granola","detail":"no token"}'
    exit 1 ;;
  sign-in)
    echo "Sign in to Granola in your browser. If it does not open, visit:"
    echo "  https://example.com/oauth?client=dmitri"
    echo "https://example.com/second"
    echo "first" >&2
    echo "last" >&2
    exit 0 ;;
  echo-stdin)
    n=$(wc -c | tr -d ' ')
    echo "stdin=$n"
    echo "first" >&2
    echo "second" >&2
    echo "" >&2
    exit 3 ;;
esac
"#;

    fn fake(dir: &Path) -> Cli {
        let script = dir.join("fake-vaire.sh");
        std::fs::write(&script, FAKE).unwrap();
        let mut cli = Cli::new_with_state_dir(PathBuf::from("/bin/sh"), dir.join("state"));
        cli.prefix = vec![script.into_os_string()];
        cli
    }

    #[test]
    fn sidecar_is_beside_the_gui() {
        let p = sidecar_path(
            Path::new("/Applications/Vaire.app/Contents/MacOS/vaire-menubar"),
            None,
            Some(Path::new("/home/fyodor")),
        );
        assert_eq!(
            p,
            PathBuf::from("/Applications/Vaire.app/Contents/MacOS").join(PROGRAM)
        );
    }

    #[test]
    fn appimage_uses_the_local_copy() {
        let p = sidecar_path(
            Path::new("/tmp/.mount_x/usr/bin/vaire-menubar"),
            Some(OsStr::new("/home/fyodor/Vaire.AppImage")),
            Some(Path::new("/home/fyodor")),
        );
        assert_eq!(
            p,
            PathBuf::from("/home/fyodor/.local/share/vaire/bin").join(PROGRAM)
        );
    }

    #[test]
    fn appimage_variables_are_kept_from_the_program() {
        let vars = [
            "LD_LIBRARY_PATH",
            "LD_PRELOAD",
            "APPDIR",
            "APPIMAGE",
            "ARGV0",
            "GIO_MODULE_DIR",
            "GDK_PIXBUF_MODULE_FILE",
            "GTK_PATH",
            "PYTHONHOME",
            "PYTHONPATH",
            "PERLLIB",
            "QT_PLUGIN_PATH",
            "HOME",
            "PATH",
            "XDG_CONFIG_HOME",
            "GTKX",
        ]
        .map(OsString::from);
        let removed = appimage_env_to_remove(vars.iter().cloned());
        let kept: Vec<_> = vars.iter().filter(|v| !removed.contains(v)).collect();
        assert_eq!(kept, ["HOME", "PATH", "XDG_CONFIG_HOME", "GTKX"]);
    }

    #[test]
    fn appimage_copy_only_when_changed() {
        let dir = tempfile::tempdir().unwrap();
        let bundled = dir.path().join("bundled");
        let dest = dir.path().join("bin/vaire");
        std::fs::write(&bundled, b"one").unwrap();
        assert!(ensure_appimage_copy(&bundled, &dest).unwrap());
        assert!(!ensure_appimage_copy(&bundled, &dest).unwrap());
        std::fs::write(&bundled, b"two").unwrap();
        assert!(ensure_appimage_copy(&bundled, &dest).unwrap());
        assert_eq!(std::fs::read(&dest).unwrap(), b"two");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn run_passes_stdin_and_keeps_last_stderr_line() {
        let dir = tempfile::tempdir().unwrap();
        let out = fake(dir.path())
            .run(&["echo-stdin"], Some("sk-ant-example"))
            .unwrap();
        assert!(!out.ok);
        assert_eq!(out.stdout.trim(), "stdin=14");
        assert_eq!(out.stderr_line, "second");
    }

    #[test]
    fn streaming_run_hands_over_only_the_first_sign_in_link() {
        let dir = tempfile::tempdir().unwrap();
        let mut urls = Vec::new();
        let out = fake(dir.path())
            .run_streaming(&["sign-in"], |line| urls.push(line.to_string()))
            .unwrap();
        assert_eq!(urls, ["https://example.com/oauth?client=dmitri"]);
        // The final result is the same as `run`'s.
        assert!(out.ok);
        assert!(out.stdout.contains("If it does not open"));
        assert_eq!(out.stderr_line, "last");
        assert_eq!(sign_in_url("Sign in at https://example.com"), None);
        assert_eq!(sign_in_url("http://example.com"), None);
        assert_eq!(
            sign_in_url(" https://example.com/x \r"),
            Some("https://example.com/x")
        );
        assert_eq!(sign_in_url("https://example.com/x y"), None);
    }

    #[test]
    fn doctor_parses_json_lines() {
        let dir = tempfile::tempdir().unwrap();
        let checks = fake(dir.path()).doctor().unwrap();
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[1].name, "granola");
        assert_eq!(checks[1].text, "no token");
    }

    #[test]
    fn doctor_without_output_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut cli = fake(dir.path());
        cli.prefix = vec!["-c".into(), "echo boom >&2; exit 1".into()];
        assert_eq!(cli.doctor().unwrap_err().to_string(), "boom");
    }

    #[test]
    fn sync_now_while_running_reports_already_syncing() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake(dir.path());
        let state = dir.path().join("state");
        let _guard = vaire::status::mark_running(&state, Local::now().fixed_offset()).unwrap();
        assert_eq!(cli.sync_now().unwrap(), SyncStart::AlreadyRunning);
    }

    #[test]
    fn sync_now_starts_when_idle() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(fake(dir.path()).sync_now().unwrap(), SyncStart::Started);
    }
}
