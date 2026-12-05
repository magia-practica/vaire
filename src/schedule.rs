//! `vaire install-schedule`: a periodic run (every 15 minutes to every 4 hours, hourly by default) through launchd (macOS), a systemd user timer
//! (Linux) or Task Scheduler (Windows). The generated files and arguments are pure functions
//! so they are unit-tested; only `install` touches the system.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

pub const LABEL: &str = "com.ignotietquasiocculti.vaire";
/// The label (and plist name) used before the bundle ID changed; an upgrade removes this job.
pub const LEGACY_LABEL: &str = "io.github.codefriar.vaire";
const TASK_NAME: &str = "vaire";

/// "hourly" for 60, else "every N minutes", for messages and unit descriptions.
fn interval_phrase(minutes: u32) -> String {
    if minutes == 60 { "hourly".to_string() } else { format!("every {minutes} minutes") }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// launchd and systemd start jobs with a minimal PATH; `git` and `claude` must still be found.
pub fn launchd_path_env(home: &Path) -> String {
    format!("{}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", home.display())
}

/// `launchd_path_env` with the directory of the resolved extraction runner in front (it also
/// supplies `node` for nvm-style shims).
pub fn path_env_with(base: &str, runner_dir: Option<&Path>) -> String {
    match runner_dir {
        Some(d) if !base.split(':').any(|x| Path::new(x) == d) => format!("{}:{base}", d.display()),
        _ => base.to_string(),
    }
}

/// The extraction runner as an absolute path: an absolute runner as-is, else the first match
/// on `path_var` (the interactive PATH).
pub fn resolve_runner(runner: &str, path_var: Option<&std::ffi::OsStr>, is_file: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let p = Path::new(runner);
    if p.is_absolute() {
        return is_file(p).then(|| p.to_path_buf());
    }
    if p.components().count() != 1 {
        return None;
    }
    let names: Vec<String> = if cfg!(target_os = "windows") { vec![format!("{runner}.exe"), runner.to_string()] } else { vec![runner.to_string()] };
    std::env::split_paths(path_var?).flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>()).find(|c| is_file(c))
}

/// The PATH baked into an installed plist.
pub fn plist_path_env(xml: &str) -> Option<String> {
    let rest = &xml[xml.find("<key>PATH</key>")?..];
    let start = rest.find("<string>")? + "<string>".len();
    let end = rest[start..].find("</string>")? + start;
    Some(rest[start..end].replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
}

pub fn plist_path() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
}

pub fn legacy_plist_path() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join("Library/LaunchAgents").join(format!("{LEGACY_LABEL}.plist")))
}

/// Boots out the pre-rename launch agent and deletes its plist, so two jobs never run. A job
/// that is not loaded is the normal case, so a failed bootout is ignored. Returns whether a
/// plist was deleted.
pub fn remove_legacy_agent(run: &mut dyn FnMut(&[&str]) -> Launchctl, domain: &str, legacy_plist: &Path) -> Result<bool> {
    run(&["bootout", &format!("{domain}/{LEGACY_LABEL}")]);
    match std::fs::remove_file(legacy_plist) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("cannot remove {}", legacy_plist.display())),
    }
}

pub struct Launchctl {
    pub ok: bool,
    /// stderr, only inspected for the I/O-error retry; never logged.
    pub text: String,
}

/// Re-installs a launch agent: bootout, wait until the service is gone, bootstrap with retries
/// on the transient I/O error. `run` executes `launchctl <args>`; `sleep` waits.
pub fn reload_agent(
    run: &mut dyn FnMut(&[&str]) -> Launchctl,
    sleep: &mut dyn FnMut(std::time::Duration),
    domain: &str,
    plist: &str,
) -> Result<()> {
    use std::time::Duration;
    let target = format!("{domain}/{LABEL}");
    // "Not loaded" is the normal case on a first install, so a failed bootout is ignored.
    run(&["bootout", &target]);
    // bootout returns before the service is gone; bootstrapping too early fails with an I/O error.
    for _ in 0..20 {
        if !run(&["print", &target]).ok {
            break;
        }
        sleep(Duration::from_millis(250));
    }
    for attempt in 0..4 {
        let r = run(&["bootstrap", domain, plist]);
        if r.ok {
            return Ok(());
        }
        let io_error = r.text.contains("Input/output error") || r.text.contains("Bootstrap failed: 5");
        if !io_error || attempt == 3 {
            bail!("launchctl bootstrap failed");
        }
        sleep(Duration::from_millis(500));
    }
    unreachable!("the loop returns or bails on its last attempt")
}

pub fn launchd_plist(exe: &Path, log_dir: &Path, path_env: &str, config: Option<&Path>, interval_minutes: u32) -> String {
    let interval_secs = interval_minutes * 60;
    let config_args = config.map_or(String::new(), |c| format!("\n        <string>--config</string>\n        <string>{}</string>", xml_escape(&c.to_string_lossy())));
    let exe = xml_escape(&exe.to_string_lossy());
    let out = xml_escape(&log_dir.join("launchd.out.log").to_string_lossy());
    let err = xml_escape(&log_dir.join("launchd.err.log").to_string_lossy());
    let path = xml_escape(path_env);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>sync</string>{config_args}
    </array>
    <key>StartInterval</key>
    <integer>{interval_secs}</integer>
    <key>RunAtLoad</key>
    <false/>
    <key>StandardOutPath</key>
    <string>{out}</string>
    <key>StandardErrorPath</key>
    <string>{err}</string>
    <key>EnvironmentVariables</key>
    <dict>
        <key>PATH</key>
        <string>{path}</string>
    </dict>
</dict>
</plist>
"#
    )
}

/// systemd quoting for one `ExecStart` word.
fn systemd_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
}

fn systemd_path(runner_dir: Option<&Path>) -> String {
    let base = "%h/.local/bin:/usr/local/bin:/usr/bin:/bin";
    match runner_dir {
        Some(d) if !base.split(':').any(|x| Path::new(x) == d) => format!("{}:{base}", d.display().to_string().replace('%', "%%")),
        _ => base.to_string(),
    }
}

pub fn systemd_units(exe: &Path, runner_dir: Option<&Path>, config: Option<&Path>, interval_minutes: u32) -> (String, String) {
    let service = format!(
        "[Unit]\nDescription=Vairë meeting notes sync\n\n[Service]\nType=oneshot\nEnvironment=PATH={}\nExecStart={} sync{}\n",
        systemd_path(runner_dir),
        systemd_quote(&exe.to_string_lossy()),
        config.map_or(String::new(), |c| format!(" --config {}", systemd_quote(&c.to_string_lossy())))
    );
    let on_calendar = match interval_minutes {
        15 => "*:0/15",
        30 => "*:0/30",
        120 => "0/2:00",
        240 => "0/4:00",
        _ => "hourly",
    };
    let timer = format!(
        "[Unit]\nDescription=Run the Vairë meeting notes sync {}\n\n[Timer]\nOnCalendar={on_calendar}\nPersistent=true\nUnit=vaire.service\n\n[Install]\nWantedBy=timers.target\n",
        interval_phrase(interval_minutes)
    );
    (service, timer)
}

/// The Windows task's command-line arguments: `sync`, plus `--config "<path>"` when baked in.
fn task_arguments(config: Option<&Path>) -> String {
    match config {
        Some(c) => format!("sync --config \"{}\"", c.display()),
        None => "sync".to_string(),
    }
}

/// Plain `schtasks /Create`; Task Scheduler cannot set "start when available" this way, so
/// [`schtasks_xml`] is tried first and these arguments are the fallback.
pub fn schtasks_args(exe: &Path, config: Option<&Path>, interval_minutes: u32) -> Vec<String> {
    let schedule: Vec<String> = match interval_minutes {
        m if m < 60 => vec!["MINUTE".into(), "/MO".into(), m.to_string()],
        60 => vec!["HOURLY".into()],
        m => vec!["HOURLY".into(), "/MO".into(), (m / 60).to_string()],
    };
    ["/Create", "/SC"]
        .iter()
        .map(|s| s.to_string())
        .chain(schedule)
        .chain(["/TN", TASK_NAME, "/TR"].iter().map(|s| s.to_string()))
        .chain([format!("\"{}\" {}", exe.display(), task_arguments(config)), "/F".to_string()])
        .collect()
}

/// The task definition with "start when available" (run a missed hour when the PC wakes).
pub fn schtasks_xml(exe: &Path, config: Option<&Path>, interval_minutes: u32) -> String {
    let interval = if interval_minutes < 60 { format!("PT{interval_minutes}M") } else { format!("PT{}H", interval_minutes / 60) };
    let exe = xml_escape(&exe.to_string_lossy());
    let args = xml_escape(&task_arguments(config));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <TimeTrigger>
      <Repetition>
        <Interval>{interval}</Interval>
        <StopAtDurationEnd>false</StopAtDurationEnd>
      </Repetition>
      <StartBoundary>2026-01-01T00:00:00</StartBoundary>
      <Enabled>true</Enabled>
    </TimeTrigger>
  </Triggers>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <StartWhenAvailable>true</StartWhenAvailable>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT1H</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{args}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

pub const MOVE_TO_APPLICATIONS: &str = "Move Vairë to Applications, then open it again.";

/// True for a macOS app run from somewhere that goes away: a mounted disk image (`/Volumes/`)
/// or Gatekeeper's randomized read-only copy (App Translocation). A schedule must not point there.
pub fn ephemeral_app_path(p: &Path) -> bool {
    let s = p.to_string_lossy();
    s.starts_with("/Volumes/") || s.contains("/AppTranslocation/")
}

/// The `vaire` executable inside the installed Vaire.app. EventKit calendar permission is
/// granted to the signed bundle, so the schedule must run the bundle's binary.
pub fn resolve_app_exe(current: &Path, home: Option<&Path>, is_file: &dyn Fn(&Path) -> bool) -> Result<PathBuf> {
    let comps: Vec<_> = current.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let in_bundle = comps.windows(3).any(|w| w[0].ends_with(".app") && w[1] == "Contents" && w[2] == "MacOS");
    if in_bundle {
        if ephemeral_app_path(current) {
            bail!(MOVE_TO_APPLICATIONS);
        }
        return Ok(current.to_path_buf());
    }
    let mut candidates = vec![PathBuf::from("/Applications/Vaire.app/Contents/MacOS/vaire")];
    if let Some(h) = home {
        candidates.push(h.join("Applications/Vaire.app/Contents/MacOS/vaire"));
    }
    candidates
        .into_iter()
        .find(|c| is_file(c))
        .context("Vaire.app is not installed: build it with scripts/build-macos-app.sh, copy target/Vaire.app to /Applications (or ~/Applications), and run `install-schedule` again (calendar access only works from the signed app bundle)")
}

fn status(program: &str, args: &[&str]) -> Result<bool> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .with_context(|| format!("could not run {program}"))
}

fn require(program: &str, args: &[&str], what: &str) -> Result<()> {
    if status(program, args)? { Ok(()) } else { bail!("{what} failed") }
}

/// The config the schedule is installed for. It must load: the runner comes from it, and an
/// unreadable config would make every scheduled run fail. The second value is the explicit
/// `--config` path to bake into the job (None when the default location is used).
pub fn load_for_install(explicit: Option<PathBuf>, default: Option<PathBuf>) -> Result<(crate::config::Config, Option<PathBuf>)> {
    use crate::config::ConfigError;
    let (path, baked) = match explicit {
        Some(p) => (p.clone(), Some(p)),
        None => (default.context("no config path")?, None),
    };
    match crate::config::load_config(&path) {
        Ok(c) => Ok((c, baked)),
        Err(ConfigError::Read { source, .. }) if baked.is_none() && source.kind() == std::io::ErrorKind::NotFound => {
            bail!("no config at {}; run `vaire init` first", path.display())
        }
        Err(ConfigError::Read { .. }) => bail!("cannot read the config at {}", path.display()),
        Err(ConfigError::Parse { .. }) => bail!("the config at {} is not valid TOML; run `vaire doctor`", path.display()),
        Err(e) => bail!("{e}"),
    }
}

pub fn absolute_config(p: &Path) -> Result<PathBuf> {
    std::path::absolute(p).with_context(|| format!("cannot make {} absolute", p.display()))
}

/// The directory of the extraction runner, resolved against the interactive PATH. The scheduled
/// job gets a fixed PATH, so this directory is baked into it. A config that cannot be read means
/// the default runner, `claude`.
fn runner_dir(cfg: &crate::config::Config) -> Option<PathBuf> {
    let runner = &cfg.extraction.runner;
    let found = resolve_runner(runner, std::env::var_os("PATH").as_deref(), &|p| p.is_file());
    if found.is_none() {
        eprintln!("warning: extraction runner `{runner}` was not found on PATH; scheduled runs will fail until it is installed or extraction.runner is an absolute path");
    }
    found.and_then(|f| f.parent().map(Path::to_path_buf))
}

/// What a (re)install is for: the loaded config and the absolute `--config` path to bake in.
struct Plan {
    cfg: crate::config::Config,
    baked: Option<PathBuf>,
}

fn plan(config: Option<PathBuf>) -> Result<Plan> {
    let (cfg, baked) = load_for_install(config, crate::config::default_config_path())?;
    let baked = baked.map(|p| absolute_config(&p)).transpose()?;
    Ok(Plan { cfg, baked })
}

pub fn install(uninstall: bool, config: Option<PathBuf>) -> Result<()> {
    let plan = if uninstall { None } else { Some(plan(config)?) };
    if cfg!(target_os = "macos") {
        install_macos(plan)
    } else if cfg!(target_os = "windows") {
        install_windows(plan)
    } else {
        install_linux(plan)
    }
}

fn home() -> Result<PathBuf> {
    dirs::home_dir().context("cannot find the home directory")
}

fn install_macos(plan: Option<Plan>) -> Result<()> {
    let home = home()?;
    let plist = plist_path().context("cannot find the home directory")?;
    let uid = String::from_utf8(Command::new("id").arg("-u").output().context("could not run id")?.stdout)?.trim().to_string();
    let domain = format!("gui/{uid}");
    let target = format!("{domain}/{LABEL}");
    let mut run = |args: &[&str]| match Command::new("launchctl").args(args).stdin(Stdio::null()).output() {
        Ok(o) => Launchctl { ok: o.status.success(), text: String::from_utf8_lossy(&o.stderr).into_owned() },
        Err(_) => Launchctl { ok: false, text: String::new() },
    };
    let legacy = legacy_plist_path().context("cannot find the home directory")?;
    let Some(plan) = plan else {
        run(&["bootout", &target]);
        let removed_legacy = remove_legacy_agent(&mut run, &domain, &legacy)?;
        if removed_legacy {
            println!("removed {}", legacy.display());
        }
        match std::fs::remove_file(&plist) {
            Ok(()) => println!("removed {}", plist.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !removed_legacy {
                    println!("no schedule installed");
                }
            }
            Err(e) => return Err(e).with_context(|| format!("cannot remove {}", plist.display())),
        }
        return Ok(());
    };
    if remove_legacy_agent(&mut run, &domain, &legacy)? {
        println!("removed the old schedule {}", legacy.display());
    }
    let current = std::env::current_exe().context("cannot find the running executable")?;
    let exe = resolve_app_exe(&current, Some(&home), &|p| p.is_file())?;
    let log_dir = crate::logging::log_dir().context("cannot find the log directory")?;
    std::fs::create_dir_all(&log_dir).with_context(|| format!("cannot create {}", log_dir.display()))?;
    let agents = plist.parent().expect("plist has a parent");
    std::fs::create_dir_all(agents).with_context(|| format!("cannot create {}", agents.display()))?;
    let path_env = path_env_with(&launchd_path_env(&home), runner_dir(&plan.cfg).as_deref());
    std::fs::write(&plist, launchd_plist(&exe, &log_dir, &path_env, plan.baked.as_deref(), plan.cfg.schedule.interval_minutes))
        .with_context(|| format!("cannot write {}", plist.display()))?;
    reload_agent(&mut run, &mut std::thread::sleep, &domain, &plist.to_string_lossy())?;
    println!("installed {} (runs {} sync {})", plist.display(), exe.display(), interval_phrase(plan.cfg.schedule.interval_minutes));
    Ok(())
}

fn install_linux(plan: Option<Plan>) -> Result<()> {
    let dir = systemd_user_dir()?;
    let (service, timer) = (dir.join("vaire.service"), dir.join("vaire.timer"));
    let Some(plan) = plan else {
        let _ = status("systemctl", &["--user", "disable", "--now", "vaire.timer"]);
        for f in [&service, &timer] {
            match std::fs::remove_file(f) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("cannot remove {}", f.display())),
            }
        }
        let _ = status("systemctl", &["--user", "daemon-reload"]);
        println!("removed the vaire systemd timer");
        return Ok(());
    };
    let exe = std::env::current_exe().context("cannot find the running executable")?;
    let (s, t) = systemd_units(&exe, runner_dir(&plan.cfg).as_deref(), plan.baked.as_deref(), plan.cfg.schedule.interval_minutes);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    std::fs::write(&service, s).with_context(|| format!("cannot write {}", service.display()))?;
    std::fs::write(&timer, t).with_context(|| format!("cannot write {}", timer.display()))?;
    require("systemctl", &["--user", "daemon-reload"], "systemctl daemon-reload")?;
    require("systemctl", &["--user", "enable", "--now", "vaire.timer"], "systemctl enable")?;
    println!("installed {} and {}", service.display(), timer.display());
    Ok(())
}

fn install_windows(plan: Option<Plan>) -> Result<()> {
    let Some(plan) = plan else {
        let _ = status("schtasks", &["/Delete", "/TN", TASK_NAME, "/F"]);
        println!("removed the vaire scheduled task");
        return Ok(());
    };
    let exe = std::env::current_exe().context("cannot find the running executable")?;
    // The XML route sets "start when available". schtasks wants UTF-16 with a byte order mark.
    let file = std::env::temp_dir().join("vaire-task.xml");
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(schtasks_xml(&exe, plan.baked.as_deref(), plan.cfg.schedule.interval_minutes).encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(&file, bytes).with_context(|| format!("cannot write {}", file.display()))?;
    let xml_ok = status("schtasks", &["/Create", "/TN", TASK_NAME, "/XML", &file.to_string_lossy(), "/F"]).unwrap_or(false);
    let _ = std::fs::remove_file(&file);
    if xml_ok {
        println!("installed the vaire scheduled task ({}, starts when available)", interval_phrase(plan.cfg.schedule.interval_minutes));
        return Ok(());
    }
    let args = schtasks_args(&exe, plan.baked.as_deref(), plan.cfg.schedule.interval_minutes);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    require("schtasks", &args, "schtasks /Create")?;
    println!("installed the vaire scheduled task ({}; could not set start-when-available)", interval_phrase(plan.cfg.schedule.interval_minutes));
    Ok(())
}

/// What the installed job runs and how often, as read back from the files or task the
/// installer wrote. `interval_minutes` is None when the job has no recognisable interval
/// (a plist from before intervals were configurable, or a hand-edited timer).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct InstalledSchedule {
    pub program: PathBuf,
    pub interval_minutes: Option<u32>,
}

/// Every element that directly holds text, as (name, text) in document order. None when the
/// XML is malformed. Only used on files we generated, so this is not a general XML reader.
fn xml_text_elements(xml: &str) -> Option<Vec<(String, String)>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let (mut out, mut cur): (Vec<(String, String)>, Option<(String, String)>) = (Vec::new(), None);
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => cur = Some((e.local_name().as_ref().to_string(), String::new())),
            Event::Text(t) => {
                if let Some((_, s)) = cur.as_mut() {
                    s.push_str(&t);
                }
            }
            Event::GeneralRef(r) => {
                if let Some((_, s)) = cur.as_mut() {
                    if let Some(c) = r.resolve_char_ref().ok()? {
                        s.push(c);
                    } else {
                        s.push_str(match &*r {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => return None,
                        });
                    }
                }
            }
            Event::End(_) => out.extend(cur.take()),
            Event::Eof => return Some(out),
            _ => {}
        }
    }
}

/// The text of the first `name` element after the `<key>` called `key`.
fn plist_value_after<'a>(items: &'a [(String, String)], key: &str, name: &str) -> Option<&'a str> {
    let at = items.iter().position(|(n, t)| n == "key" && t == key)?;
    items[at + 1..].iter().find(|(n, _)| n == name).map(|(_, t)| t.as_str())
}

/// The program and interval of an installed launchd plist: the first `ProgramArguments`
/// string and `StartInterval` / 60.
pub fn parse_launchd(xml: &str) -> Option<InstalledSchedule> {
    let items = xml_text_elements(xml)?;
    let program = plist_value_after(&items, "ProgramArguments", "string")?;
    let interval_minutes = plist_value_after(&items, "StartInterval", "integer").and_then(|s| s.trim().parse::<u32>().ok()).map(|secs| secs / 60);
    Some(InstalledSchedule { program: PathBuf::from(program), interval_minutes })
}

/// The first word of an `ExecStart` value, undoing `systemd_quote` (and the `%%` escape).
fn systemd_first_word(value: &str) -> Option<String> {
    let value = value.trim_start();
    let mut chars = value.chars().peekable();
    let mut word = String::new();
    if chars.peek() == Some(&'"') {
        chars.next();
        loop {
            match chars.next()? {
                '"' => return Some(word),
                '\\' => word.push(chars.next()?),
                '%' if chars.peek() == Some(&'%') => {
                    chars.next();
                    word.push('%');
                }
                c => word.push(c),
            }
        }
    }
    for c in chars {
        if c.is_whitespace() {
            break;
        }
        word.push(c);
    }
    Some(word).filter(|w| !w.is_empty())
}

/// The reverse of the `OnCalendar` map in `systemd_units`.
fn interval_from_on_calendar(value: &str) -> Option<u32> {
    match value.trim() {
        "*:0/15" => Some(15),
        "*:0/30" => Some(30),
        "hourly" => Some(60),
        "0/2:00" => Some(120),
        "0/4:00" => Some(240),
        _ => None,
    }
}

/// The program from the service unit's `ExecStart` and the interval from the timer's `OnCalendar`.
pub fn parse_systemd(service: &str, timer: &str) -> Option<InstalledSchedule> {
    let exec = service.lines().find_map(|l| l.strip_prefix("ExecStart="))?;
    let program = PathBuf::from(systemd_first_word(exec)?);
    let interval_minutes = timer.lines().find_map(|l| l.strip_prefix("OnCalendar=")).and_then(interval_from_on_calendar);
    Some(InstalledSchedule { program, interval_minutes })
}

/// The program from `<Command>` and the interval from the trigger's `<Interval>` (PT15M, PT4H).
pub fn parse_schtasks_xml(xml: &str) -> Option<InstalledSchedule> {
    let items = xml_text_elements(xml)?;
    let text = |name: &str| items.iter().find(|(n, _)| n == name).map(|(_, t)| t.trim());
    let program = PathBuf::from(text("Command").filter(|c| !c.is_empty())?);
    let interval_minutes = text("Interval").and_then(|iso| {
        let n = |suffix: char| iso.strip_prefix("PT")?.strip_suffix(suffix)?.parse::<u32>().ok();
        n('M').or_else(|| n('H').map(|h| h * 60))
    });
    Some(InstalledSchedule { program, interval_minutes })
}

/// Text from a command's stdout: `schtasks /Query /XML` emits UTF-16 with a byte order mark.
fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], from: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.chunks_exact(2).map(|c| from([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// The schedule installed on this machine, or None when there is none or it cannot be read.
/// Never fails loudly: a missing file, an absent task and an unreadable one all mean None.
pub fn installed() -> Option<InstalledSchedule> {
    if cfg!(target_os = "macos") {
        parse_launchd(&std::fs::read_to_string(plist_path()?).ok()?)
    } else if cfg!(target_os = "windows") {
        let out = Command::new("schtasks").args(["/Query", "/TN", TASK_NAME, "/XML"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        if !out.status.success() {
            return None;
        }
        parse_schtasks_xml(&decode_text(&out.stdout))
    } else {
        let dir = systemd_user_dir().ok()?;
        let service = std::fs::read_to_string(dir.join("vaire.service")).ok()?;
        // A missing timer still shows the program; the interval is then unknown.
        let timer = std::fs::read_to_string(dir.join("vaire.timer")).unwrap_or_default();
        parse_systemd(&service, &timer)
    }
}

/// `$XDG_CONFIG_HOME/systemd/user`, else `~/.config/systemd/user`.
fn systemd_user_dir() -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .map_or_else(|| home().map(|h| h.join(".config")), Ok)?;
    Ok(config.join("systemd/user"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn well_formed(xml: &str) {
        let mut r = quick_xml::Reader::from_str(xml);
        loop {
            match r.read_event().unwrap() {
                quick_xml::events::Event::Eof => break,
                _ => {}
            }
        }
    }

    // launchd plists are only generated on macOS; the log paths use the host's separator.
    #[cfg(unix)]
    #[test]
    fn launchd_plist_contents() {
        let exe = Path::new("/Applications/Vaire.app/Contents/MacOS/vaire");
        let xml = launchd_plist(exe, Path::new("/Users/k/Library/Logs/vaire"), "/usr/bin:/bin", None, 60);
        well_formed(&xml);
        assert!(xml.contains("<key>Label</key>\n    <string>com.ignotietquasiocculti.vaire</string>"), "{xml}");
        assert!(xml.contains(
            "<key>ProgramArguments</key>\n    <array>\n        <string>/Applications/Vaire.app/Contents/MacOS/vaire</string>\n        <string>sync</string>\n    </array>"
        ), "{xml}");
        assert!(xml.contains("<key>StartInterval</key>\n    <integer>3600</integer>"));
        assert!(xml.contains("<key>RunAtLoad</key>\n    <false/>"));
        assert!(xml.contains("<key>StandardOutPath</key>\n    <string>/Users/k/Library/Logs/vaire/launchd.out.log</string>"));
        assert!(xml.contains("<key>StandardErrorPath</key>\n    <string>/Users/k/Library/Logs/vaire/launchd.err.log</string>"));
        assert!(xml.contains("<key>PATH</key>\n        <string>/usr/bin:/bin</string>"));
    }

    #[test]
    fn launchd_plist_escapes_paths() {
        let xml = launchd_plist(Path::new("/A&B/<x>/vaire"), Path::new("/l"), "/p", None, 60);
        well_formed(&xml);
        assert!(xml.contains("/A&amp;B/&lt;x&gt;/vaire"), "{xml}");
    }

    #[test]
    fn launchd_path_includes_user_and_homebrew_bins() {
        let p = launchd_path_env(Path::new("/Users/k"));
        assert!(p.starts_with("/Users/k/.local/bin:"), "{p}");
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
            assert!(p.split(':').any(|x| x == d), "{p}");
        }
    }

    #[test]
    fn systemd_units_contents() {
        let (service, timer) = systemd_units(Path::new("/home/k/bin/vaire"), None, None, 60);
        assert!(service.contains("[Service]\nType=oneshot\n"), "{service}");
        assert!(service.contains("ExecStart=\"/home/k/bin/vaire\" sync\n"), "{service}");
        assert!(service.contains("Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin\n"), "{service}");
        assert!(timer.contains("[Timer]\nOnCalendar=hourly\nPersistent=true\n"), "{timer}");
        assert!(timer.contains("Unit=vaire.service\n"));
        assert!(timer.contains("[Install]\nWantedBy=timers.target\n"));
    }

    #[test]
    fn systemd_units_quote_odd_paths() {
        let (service, _) = systemd_units(Path::new("/home/k/my \"bin\"/vaire"), None, None, 60);
        assert!(service.contains("ExecStart=\"/home/k/my \\\"bin\\\"/vaire\" sync\n"), "{service}");
    }

    #[test]
    fn schtasks_args() {
        let a = super::schtasks_args(Path::new(r"C:\Program Files\Vaire\vaire.exe"), None, 60);
        assert_eq!(
            a,
            ["/Create", "/SC", "HOURLY", "/TN", "vaire", "/TR", r#""C:\Program Files\Vaire\vaire.exe" sync"#, "/F"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn launchd_interval_15() {
        let xml = launchd_plist(Path::new("/A/vaire"), Path::new("/l"), "/p", None, 15);
        well_formed(&xml);
        assert!(xml.contains("<key>StartInterval</key>\n    <integer>900</integer>"), "{xml}");
    }

    #[test]
    fn systemd_interval_mapping() {
        let timer = |m| systemd_units(Path::new("/v"), None, None, m).1;
        for (m, cal) in [(15, "*:0/15"), (30, "*:0/30"), (60, "hourly"), (120, "0/2:00"), (240, "0/4:00")] {
            let t = timer(m);
            assert!(t.contains(&format!("[Timer]\nOnCalendar={cal}\nPersistent=true\n")), "{m}: {t}");
        }
        assert!(timer(15).contains("Description=Run the Vairë meeting notes sync every 15 minutes\n"));
        assert!(timer(60).contains("Description=Run the Vairë meeting notes sync hourly\n"));
    }

    #[test]
    fn schtasks_interval_mapping() {
        let exe = Path::new(r"C:\V\vaire.exe");
        for (m, iso) in [(15, "PT15M"), (30, "PT30M"), (60, "PT1H"), (120, "PT2H"), (240, "PT4H")] {
            let xml = schtasks_xml(exe, None, m);
            assert!(xml.contains(&format!("<Interval>{iso}</Interval>")), "{m}: {xml}");
        }
        let a = super::schtasks_args(exe, None, 15);
        assert_eq!(&a[1..5], ["/SC", "MINUTE", "/MO", "15"]);
        let a = super::schtasks_args(exe, None, 60);
        assert_eq!(&a[1..3], ["/SC", "HOURLY"]);
        assert!(!a.contains(&"/MO".to_string()));
        let a = super::schtasks_args(exe, None, 240);
        assert_eq!(&a[1..5], ["/SC", "HOURLY", "/MO", "4"]);
    }

    #[test]
    fn interval_phrase() {
        assert_eq!(super::interval_phrase(60), "hourly");
        assert_eq!(super::interval_phrase(15), "every 15 minutes");
        assert_eq!(super::interval_phrase(120), "every 120 minutes");
    }

    #[test]
    fn schtasks_xml_starts_when_available() {
        let xml = schtasks_xml(Path::new(r"C:\Program Files\Vaire\vaire.exe"), None, 60);
        well_formed(&xml);
        assert!(xml.contains("<StartWhenAvailable>true</StartWhenAvailable>"));
        assert!(xml.contains("<Interval>PT1H</Interval>"));
        assert!(xml.contains(r"<Command>C:\Program Files\Vaire\vaire.exe</Command>"));
        assert!(xml.contains("<Arguments>sync</Arguments>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT1H</ExecutionTimeLimit>"));
        assert!(xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
    }

    #[test]
    fn app_exe_inside_a_bundle_is_used_as_is() {
        let cur = Path::new("/Users/k/dev/Vaire.app/Contents/MacOS/vaire");
        let r = resolve_app_exe(cur, Some(Path::new("/Users/k")), &|_| false).unwrap();
        assert_eq!(r, cur);
    }

    #[test]
    fn app_exe_outside_a_bundle_prefers_system_applications() {
        let cur = Path::new("/Users/k/src/vaire/target/release/vaire");
        let sys = PathBuf::from("/Applications/Vaire.app/Contents/MacOS/vaire");
        let user = PathBuf::from("/Users/k/Applications/Vaire.app/Contents/MacOS/vaire");
        let both = |p: &Path| p == sys || p == user;
        assert_eq!(resolve_app_exe(cur, Some(Path::new("/Users/k")), &both).unwrap(), sys);
        let only_user = |p: &Path| p == user;
        assert_eq!(resolve_app_exe(cur, Some(Path::new("/Users/k")), &only_user).unwrap(), user);
    }

    #[test]
    fn app_exe_on_a_disk_image_or_translocated_is_refused() {
        for cur in [
            "/Volumes/Vaire/Vaire.app/Contents/MacOS/vaire",
            "/private/var/folders/xy/T/AppTranslocation/0A1B/d/Vaire.app/Contents/MacOS/vaire",
        ] {
            assert!(ephemeral_app_path(Path::new(cur)), "{cur}");
            let e = resolve_app_exe(Path::new(cur), Some(Path::new("/Users/k")), &|_| true).unwrap_err().to_string();
            assert_eq!(e, MOVE_TO_APPLICATIONS);
        }
        assert_eq!(MOVE_TO_APPLICATIONS, "Move Vairë to Applications, then open it again.");
        for cur in ["/Applications/Vaire.app/Contents/MacOS/vaire", "/Users/k/Volumes/Vaire.app/Contents/MacOS/vaire"] {
            assert!(!ephemeral_app_path(Path::new(cur)), "{cur}");
        }
    }

    #[test]
    fn app_exe_missing_says_how_to_build_it() {
        let cur = Path::new("/Users/k/src/vaire/target/release/vaire");
        let e = resolve_app_exe(cur, Some(Path::new("/Users/k")), &|_| false).unwrap_err().to_string();
        assert!(e.contains("scripts/build-macos-app.sh") && e.contains("/Applications"), "{e}");
    }

    #[test]
    fn systemd_path_gets_the_runner_dir_first() {
        let (service, _) = systemd_units(Path::new("/v"), Some(Path::new("/home/k/.nvm/bin")), None, 60);
        assert!(service.contains("Environment=PATH=/home/k/.nvm/bin:%h/.local/bin:/usr/local/bin:/usr/bin:/bin\n"), "{service}");
    }

    #[test]
    fn path_env_prepends_the_runner_dir_once() {
        let base = launchd_path_env(Path::new("/Users/k"));
        let p = path_env_with(&base, Some(Path::new("/Users/k/.nvm/v22/bin")));
        assert!(p.starts_with("/Users/k/.nvm/v22/bin:/Users/k/.local/bin:"), "{p}");
        // Already on the path: unchanged. No runner dir: unchanged.
        assert_eq!(path_env_with(&base, Some(Path::new("/opt/homebrew/bin"))), base);
        assert_eq!(path_env_with(&base, None), base);
    }

    #[test]
    fn runner_resolution() {
        // Absolute paths and PATH separators in the host's form.
        let abs = |p: &str| if cfg!(windows) { PathBuf::from(format!("C:{p}")) } else { PathBuf::from(p) };
        let bin = abs("/n/bin");
        let runner = abs("/abs/runner");
        let present = |p: &Path| p == bin.join("claude") || p == runner;
        let path = std::env::join_paths([abs("/usr/bin"), bin.clone()]).unwrap();
        assert_eq!(resolve_runner("claude", Some(&path), &present), Some(bin.join("claude")));
        let s = |p: &Path| p.to_str().unwrap().to_string();
        assert_eq!(resolve_runner(&s(&runner), None, &present), Some(runner.clone()));
        assert_eq!(resolve_runner(&s(&abs("/abs/missing")), Some(&path), &present), None);
        assert_eq!(resolve_runner("nope", Some(&path), &present), None);
        assert_eq!(resolve_runner("claude", None, &present), None);
    }

    #[cfg(windows)]
    #[test]
    fn runner_resolution_prefers_the_exe_on_windows() {
        let bin = PathBuf::from(r"C:\n\bin");
        let present = |p: &Path| p == bin.join("claude.exe") || p == bin.join("claude");
        let path = std::env::join_paths([bin.clone()]).unwrap();
        assert_eq!(resolve_runner("claude", Some(&path), &present), Some(bin.join("claude.exe")));
    }

    #[test]
    fn plist_path_round_trips() {
        let xml = launchd_plist(Path::new("/e"), Path::new("/l"), "/a&b:/c", None, 60);
        assert_eq!(plist_path_env(&xml).as_deref(), Some("/a&b:/c"));
        assert_eq!(plist_path_env("<plist/>"), None);
    }

    /// Fake launchctl: `print` succeeds `loaded_polls` times, then fails (service gone);
    /// `bootstrap` fails with an I/O error `io_failures` times, then succeeds.
    fn run_reload(loaded_polls: usize, io_failures: usize, other_failure: bool) -> (Result<()>, Vec<String>, usize) {
        let mut log: Vec<String> = Vec::new();
        let (mut polls, mut fails) = (loaded_polls, io_failures);
        let mut slept = 0usize;
        let r = {
            let mut run = |a: &[&str]| {
                log.push(a[0].to_string());
                match a[0] {
                    "bootout" => Launchctl { ok: true, text: String::new() },
                    "print" if polls > 0 => {
                        polls -= 1;
                        Launchctl { ok: true, text: String::new() }
                    }
                    "print" => Launchctl { ok: false, text: "Could not find service".into() },
                    "bootstrap" if other_failure => Launchctl { ok: false, text: "Bootstrap failed: 125: Domain does not support specified action".into() },
                    "bootstrap" if fails > 0 => {
                        fails -= 1;
                        Launchctl { ok: false, text: "Bootstrap failed: 5: Input/output error".into() }
                    }
                    "bootstrap" => Launchctl { ok: true, text: String::new() },
                    _ => unreachable!(),
                }
            };
            reload_agent(&mut run, &mut |_| slept += 1, "gui/501", "/p.plist")
        };
        (r, log, slept)
    }

    #[test]
    fn legacy_agent_is_booted_out_and_its_plist_deleted() {
        let d = tempfile::tempdir().unwrap();
        let plist = d.path().join(format!("{LEGACY_LABEL}.plist"));
        std::fs::write(&plist, "<plist/>").unwrap();
        let mut cmds: Vec<Vec<String>> = Vec::new();
        let mut run = |a: &[&str]| {
            cmds.push(a.iter().map(|s| s.to_string()).collect());
            Launchctl { ok: true, text: String::new() }
        };
        assert!(remove_legacy_agent(&mut run, "gui/501", &plist).unwrap());
        assert_eq!(cmds, vec![vec!["bootout".to_string(), "gui/501/io.github.codefriar.vaire".to_string()]]);
        assert!(!plist.exists());
        // Already gone: still booted out (it may be loaded), nothing to delete, no error.
        let mut run = |_: &[&str]| Launchctl { ok: false, text: "Could not find service".into() };
        assert!(!remove_legacy_agent(&mut run, "gui/501", &plist).unwrap());
    }

    #[test]
    fn legacy_and_current_plist_paths_differ() {
        assert_ne!(legacy_plist_path(), plist_path());
        assert!(legacy_plist_path().unwrap().ends_with("io.github.codefriar.vaire.plist"));
        assert!(plist_path().unwrap().ends_with("com.ignotietquasiocculti.vaire.plist"));
    }

    #[test]
    fn reload_waits_for_the_service_to_go_then_bootstraps() {
        let (r, log, slept) = run_reload(3, 0, false);
        r.unwrap();
        assert_eq!(log, ["bootout", "print", "print", "print", "print", "bootstrap"]);
        assert_eq!(slept, 3);
    }

    #[test]
    fn reload_gives_up_waiting_after_about_5_seconds_and_still_bootstraps() {
        let (r, log, slept) = run_reload(1000, 0, false);
        r.unwrap();
        assert_eq!(log.iter().filter(|c| *c == "print").count(), 20);
        assert_eq!(slept, 20); // 20 x 250 ms
        assert_eq!(log.last().unwrap(), "bootstrap");
    }

    #[test]
    fn reload_retries_io_errors_up_to_3_times() {
        let (r, log, _) = run_reload(0, 2, false);
        r.unwrap();
        assert_eq!(log.iter().filter(|c| *c == "bootstrap").count(), 3);
        let (r, log, _) = run_reload(0, 3, false);
        r.unwrap();
        assert_eq!(log.iter().filter(|c| *c == "bootstrap").count(), 4);
        let (r, log, _) = run_reload(0, 4, false);
        assert!(r.is_err());
        assert_eq!(log.iter().filter(|c| *c == "bootstrap").count(), 4);
    }

    #[test]
    fn reload_does_not_retry_other_failures() {
        let (r, log, _) = run_reload(0, 0, true);
        assert!(r.unwrap_err().to_string().contains("bootstrap"));
        assert_eq!(log.iter().filter(|c| *c == "bootstrap").count(), 1);
    }

    // ---- fix round 2: --config baked into the job, strict config loading

    #[test]
    fn plist_bakes_the_config_path_as_separate_arguments() {
        let xml = launchd_plist(Path::new("/A/vaire"), Path::new("/l"), "/p", Some(Path::new("/Users/k/My Notes/c&d.toml")), 60);
        well_formed(&xml);
        assert!(xml.contains(
            "<string>/A/vaire</string>\n        <string>sync</string>\n        <string>--config</string>\n        <string>/Users/k/My Notes/c&amp;d.toml</string>\n    </array>"
        ), "{xml}");
        let plain = launchd_plist(Path::new("/A/vaire"), Path::new("/l"), "/p", None, 60);
        assert!(!plain.contains("--config"));
    }

    #[test]
    fn systemd_bakes_the_quoted_config_path() {
        let (service, _) = systemd_units(Path::new("/home/k/vaire"), None, Some(Path::new("/home/k/my notes/c.toml")), 60);
        assert!(service.contains("ExecStart=\"/home/k/vaire\" sync --config \"/home/k/my notes/c.toml\"\n"), "{service}");
        let (plain, _) = systemd_units(Path::new("/home/k/vaire"), None, None, 60);
        assert!(plain.contains("ExecStart=\"/home/k/vaire\" sync\n"));
    }

    #[test]
    fn schtasks_bake_the_quoted_config_path() {
        let exe = Path::new(r"C:\Program Files\Vaire\vaire.exe");
        let cfg = Path::new(r"C:\Users\K K\AppData\Roaming\vaire\c.toml");
        let a = super::schtasks_args(exe, Some(cfg), 60);
        assert_eq!(a[6], r#""C:\Program Files\Vaire\vaire.exe" sync --config "C:\Users\K K\AppData\Roaming\vaire\c.toml""#);
        let xml = schtasks_xml(exe, Some(cfg), 60);
        well_formed(&xml);
        assert!(xml.contains(r#"<Arguments>sync --config "C:\Users\K K\AppData\Roaming\vaire\c.toml"</Arguments>"#), "{xml}");
        assert!(schtasks_xml(exe, None, 60).contains("<Arguments>sync</Arguments>"));
    }

    fn valid_config(dir: &Path) -> PathBuf {
        let p = dir.join("c.toml");
        std::fs::write(&p, "owner_name = \"K\"\nowner_emails = [\"k@x.com\"]\nnotes_repo_path = \"/n\"\n").unwrap();
        p
    }

    #[test]
    fn install_config_must_load() {
        let d = tempfile::tempdir().unwrap();
        let ok = valid_config(d.path());
        let (cfg, baked) = load_for_install(Some(ok.clone()), None).unwrap();
        assert_eq!(cfg.extraction.runner, "claude");
        assert_eq!(baked, Some(ok.clone()));
        // Default config: used, and not baked in.
        let (_, baked) = load_for_install(None, Some(ok)).unwrap();
        assert_eq!(baked, None);
    }

    #[test]
    fn install_fails_on_missing_or_bad_config_without_echoing_content() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("nope.toml");
        let e = load_for_install(Some(missing.clone()), None).unwrap_err().to_string();
        assert!(e.contains("cannot read the config") && e.contains("nope.toml"), "{e}");
        let e = load_for_install(None, Some(missing)).unwrap_err().to_string();
        assert!(e.contains("run `vaire init` first"), "{e}");
        let bad = d.path().join("bad.toml");
        std::fs::write(&bad, "owner_name = \"SECRET-LINE\" oops\n").unwrap();
        for e in [load_for_install(Some(bad.clone()), None), load_for_install(None, Some(bad))] {
            let e = e.unwrap_err().to_string();
            assert!(e.contains("not valid") && !e.contains("SECRET-LINE"), "{e}");
        }
        assert!(load_for_install(None, None).unwrap_err().to_string().contains("no config path"));
    }

    #[test]
    fn explicit_config_is_made_absolute() {
        let abs = absolute_config(Path::new("rel/c.toml")).unwrap();
        assert!(abs.is_absolute() && abs.ends_with("rel/c.toml"));
    }

    // ---- reading the installed schedule back

    #[test]
    fn parse_launchd_round_trips_the_generator() {
        let exe = Path::new("/Users/sonia/My Apps & Tools/vaire");
        for m in [15, 240] {
            let xml = launchd_plist(exe, Path::new("/l"), "/p", Some(Path::new("/Users/sonia/c&d.toml")), m);
            assert_eq!(parse_launchd(&xml), Some(InstalledSchedule { program: exe.to_path_buf(), interval_minutes: Some(m) }), "{m}");
        }
    }

    #[test]
    fn parse_launchd_legacy_plist_has_no_interval() {
        let xml = launchd_plist(Path::new("/A/vaire"), Path::new("/l"), "/p", None, 60)
            .replace("    <key>StartInterval</key>\n    <integer>3600</integer>\n", "");
        assert!(!xml.contains("StartInterval"));
        assert_eq!(parse_launchd(&xml), Some(InstalledSchedule { program: PathBuf::from("/A/vaire"), interval_minutes: None }));
    }

    #[test]
    fn parse_systemd_round_trips_the_generator() {
        let exe = Path::new("/Users/sonia/My Apps & Tools/vaire");
        for m in [15, 30, 60, 120, 240] {
            let (service, timer) = systemd_units(exe, None, Some(Path::new("/home/s/c.toml")), m);
            assert_eq!(parse_systemd(&service, &timer), Some(InstalledSchedule { program: exe.to_path_buf(), interval_minutes: Some(m) }), "{m}");
        }
        // Quotes, backslashes and percent signs survive the unquoting.
        let odd = Path::new("/home/k/my \"bin\"/50% \\ vaire");
        let (service, timer) = systemd_units(odd, None, None, 60);
        assert_eq!(parse_systemd(&service, &timer).unwrap().program, odd);
        // An OnCalendar we did not write: program known, interval unknown.
        let (service, _) = systemd_units(exe, None, None, 60);
        let timer = "[Timer]\nOnCalendar=*-*-* 03:00:00\n";
        assert_eq!(parse_systemd(&service, timer), Some(InstalledSchedule { program: exe.to_path_buf(), interval_minutes: None }));
    }

    #[test]
    fn parse_schtasks_round_trips_the_generator() {
        let exe = Path::new(r"C:\Program Files\Vaire & Co\vaire.exe");
        for m in [15, 240] {
            let xml = schtasks_xml(exe, Some(Path::new(r"C:\Users\K K\c.toml")), m);
            assert_eq!(parse_schtasks_xml(&xml), Some(InstalledSchedule { program: exe.to_path_buf(), interval_minutes: Some(m) }), "{m}");
        }
        for (m, iso) in [(30, "PT30M"), (60, "PT1H"), (120, "PT2H")] {
            assert_eq!(parse_schtasks_xml(&schtasks_xml(exe, None, m)).unwrap().interval_minutes, Some(m), "{iso}");
        }
    }

    #[test]
    fn parsers_return_none_for_garbage() {
        assert_eq!(parse_launchd("not xml at all"), None);
        assert_eq!(parse_launchd("<plist><dict></dict></plist>"), None);
        assert_eq!(parse_systemd("garbage", "garbage"), None);
        assert_eq!(parse_schtasks_xml("garbage"), None);
        assert_eq!(parse_schtasks_xml("<Task></Task>"), None);
    }

    #[test]
    fn schtasks_output_is_decoded_from_utf16_or_utf8() {
        let text = "<Command>C:\\Vairë\\vaire.exe</Command>";
        let mut le = vec![0xFF, 0xFE];
        le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let mut be = vec![0xFE, 0xFF];
        be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_text(&le), text);
        assert_eq!(decode_text(&be), text);
        assert_eq!(decode_text(text.as_bytes()), text);
    }

    #[test]
    fn installed_serializes_and_deserializes() {
        let s = InstalledSchedule { program: PathBuf::from("/v"), interval_minutes: Some(30) };
        let back: InstalledSchedule = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
