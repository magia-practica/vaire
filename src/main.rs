use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  vaire sync [--backfill-batches N] [--config PATH]
  vaire auth granola
  vaire auth google [--config PATH] [--client-file PATH]
  vaire auth calendar
  vaire auth anthropic
  vaire auth anthropic --remove
  vaire doctor [--json] [--config PATH]
  vaire status [--json] [--config PATH]
  vaire init [--config PATH] [--force]
  vaire install-schedule [--config PATH] [--uninstall]
  vaire --version";

/// True when this process is the only one attached to its console, as when Task Scheduler
/// starts it: the console was made for it alone. 0 means no console (or the call failed).
#[cfg_attr(not(windows), allow(dead_code))]
fn owns_console_alone(console_processes: u32) -> bool {
    console_processes == 1
}

/// Windows: a scheduled run gets a console window of its own; drop it at once so it does not
/// sit on screen for the whole run. Run from a terminal, the console is shared and kept.
/// Output after this goes nowhere: Rust's standard streams treat the invalid handle as success.
#[cfg(windows)]
fn hide_own_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
        fn FreeConsole() -> i32;
    }
    let mut ids = [0u32; 4];
    // SAFETY: the buffer is valid for `ids.len()` entries; both calls take no other pointers.
    let count = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) };
    if owns_console_alone(count) {
        unsafe {
            FreeConsole();
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    #[cfg(windows)]
    hide_own_console();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["--version" | "-V"] => {
            println!("vaire {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        ["sync", rest @ ..] => return sync(rest).await,
        ["doctor", rest @ ..] => return doctor(rest).await,
        ["status", rest @ ..] => return status(rest),
        ["init", rest @ ..] => return init(rest),
        ["auth", "granola"] => auth_granola().await,
        ["auth", "anthropic"] => auth_anthropic(false),
        ["auth", "anthropic", "--remove"] => auth_anthropic(true),
        ["auth", "calendar"] => return auth_calendar(),
        ["auth", "google", rest @ ..] => match google_flags(rest) {
            Some((config, client_file)) => auth_google(config, client_file).await,
            None => return usage(),
        },
        ["install-schedule", rest @ ..] => match install_schedule_flags(rest) {
            Some((uninstall, config)) => vaire::schedule::install(uninstall, config),
            None => return usage(),
        },
        ["spike", "granola", out_dir] => vaire::spike::granola(&PathBuf::from(out_dir)).await,
        ["spike", "granola-adapter"] => vaire::spike::granola_adapter(None).await,
        ["spike", "granola-adapter", config] => vaire::spike::granola_adapter(Some(&PathBuf::from(config))).await,
        ["spike", "gemini"] => vaire::spike::gemini(None).await,
        ["spike", "gemini", client_file] => vaire::spike::gemini(Some(PathBuf::from(client_file))).await,
        ["spike", "yogurt"] => vaire::spike::yogurt().await,
        ["spike", "eventkit", from, to, out] => vaire::spike::eventkit(from, to, &PathBuf::from(out)),
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// Parses `[--config PATH] [--client-file PATH]` in any order.
fn google_flags(args: &[&str]) -> Option<(Option<PathBuf>, Option<PathBuf>)> {
    let (mut config, mut client_file) = (None, None);
    let mut it = args.iter();
    while let Some(&a) = it.next() {
        match a {
            "--config" if config.is_none() => config = Some(PathBuf::from(it.next()?)),
            "--client-file" if client_file.is_none() => client_file = Some(PathBuf::from(it.next()?)),
            _ => return None,
        }
    }
    Some((config, client_file))
}

/// Parses `[--config PATH] [--uninstall]` in any order.
fn install_schedule_flags(args: &[&str]) -> Option<(bool, Option<PathBuf>)> {
    let (mut uninstall, mut config) = (false, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--uninstall" => uninstall = true,
            "--config" => config = Some(PathBuf::from(it.next()?)),
            _ => return None,
        }
    }
    Some((uninstall, config))
}

fn resolve_config(config: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    config.or_else(vaire::config::default_config_path).ok_or_else(|| anyhow::anyhow!("no config path"))
}

/// `vaire sync`: prints the run report as JSON. Exits 0 when the run finished (even degraded
/// or with per-meeting errors), 1 on a fatal error, 2 on bad arguments.
async fn sync(args: &[&str]) -> ExitCode {
    let mut batches: u32 = 1;
    let mut config: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match (*a, it.next()) {
            ("--backfill-batches", Some(n)) => match n.parse() {
                Ok(n) => batches = n,
                Err(_) => return usage(),
            },
            ("--config", Some(p)) => config = Some(PathBuf::from(p)),
            _ => return usage(),
        }
    }
    let _log_guard = vaire::logging::init();
    let started = chrono::Local::now().fixed_offset();
    let run = async {
        let path = resolve_config(config)?;
        let cfg = vaire::config::load_config(&path)?;
        vaire::sync::check_notes_root(&cfg)?;
        let deps = vaire::sync::deps_from_config(&cfg)?;
        let now = chrono::Local::now().fixed_offset();
        vaire::sync::run(&cfg, deps, now, batches).await
    };
    let state_dir = vaire::sync::default_state_dir();
    let now = chrono::Local::now().fixed_offset();
    match run.await {
        Ok(report) => {
            log_report(&report);
            write_status(&state_dir, &vaire::status::from_report(&report, started, chrono::Local::now().fixed_offset()));
            notify(&vaire::notify::conditions_in_report(&report), &state_dir, now);
            println!("{}", serde_json::to_string_pretty(&report).expect("report serializes"));
            ExitCode::SUCCESS
        }
        Err(e) => {
            let text = format!("{e:#}");
            tracing::error!(error = %text, "sync failed");
            write_status(&state_dir, &vaire::status::from_fatal(&text, started, chrono::Local::now().fixed_offset()));
            notify(&vaire::notify::fatal_conditions(&text), &state_dir, now);
            eprintln!("error: {text}");
            ExitCode::FAILURE
        }
    }
}

/// A write failure is logged and does not change the exit code.
fn write_status(state_dir: &std::path::Path, run: &vaire::status::LastRun) {
    if let Err(e) = vaire::status::write_last_run(state_dir, run) {
        tracing::warn!(error = %format!("{e:#}"), "could not write last-run.json");
    }
}

fn notify(conds: &[vaire::notify::Condition], state_dir: &std::path::Path, now: chrono::DateTime<chrono::FixedOffset>) {
    let menu_app = std::env::current_exe().is_ok_and(|exe| vaire::notify::runs_from_menu_app(&exe, &|p| p.is_file()));
    vaire::notify::notify_due(conds, state_dir, now, menu_app, &mut vaire::notify::desktop);
}

/// Counts, keys, source names and content-free errors only.
fn log_report(r: &vaire::sync::RunReport) {
    tracing::info!(
        written = r.written,
        moved = r.moved,
        unchanged = r.unchanged,
        skipped_final = r.skipped_final,
        skipped_live_edit = r.skipped_live_edit,
        errors = r.errors.len(),
        warnings = r.warnings.len(),
        degraded = r.degraded,
        committed = r.commit.is_some(),
        pushed = r.pushed,
        another_run_active = r.another_run_active,
        "sync finished"
    );
    for (s, st) in &r.per_source {
        tracing::info!(source = s.as_str(), status = ?st, "source");
    }
    for (s, why) in &r.unavailable {
        tracing::warn!(source = s.as_str(), reason = %why, "source unavailable");
    }
    for e in &r.errors {
        tracing::warn!(error = %e, "run error");
    }
    for w in &r.warnings {
        tracing::warn!(warning = %w, "run warning");
    }
}

/// Parses `[--json] [--config PATH]` in any order.
fn json_config_flags(args: &[&str]) -> Option<(bool, Option<PathBuf>)> {
    let (mut json, mut config) = (false, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--json" => json = true,
            "--config" => config = Some(PathBuf::from(it.next()?)),
            _ => return None,
        }
    }
    Some((json, config))
}

/// `vaire status`: config health, last run, running marker and schedule. Exits 0 even when the
/// config does not load.
fn status(args: &[&str]) -> ExitCode {
    let Some((json, config)) = json_config_flags(args) else { return usage() };
    let now = chrono::Local::now().fixed_offset();
    let r = vaire::status::status_report(config.as_deref(), &vaire::sync::default_state_dir(), vaire::schedule::installed(), now);
    if json {
        match serde_json::to_string_pretty(&r) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }
    let path = r.config_path.as_ref().map_or("(none)".to_string(), |p| p.display().to_string());
    match &r.config_error {
        None => println!("config: {path} (ok)"),
        Some(e) => println!("config: {path} (error: {e})"),
    }
    match &r.last_run {
        Some(l) => println!("last sync: {} {:?}, {} written", l.finished_at.to_rfc3339(), l.outcome, l.written),
        None => println!("last sync: never"),
    }
    println!("syncing: {}", if r.running_since.is_some() { "yes" } else { "no" });
    match &r.schedule {
        Some(s) => match s.interval_minutes {
            Some(n) => println!("schedule: every {n} minutes, runs {}", s.program.display()),
            None => println!("schedule: installed, runs {}", s.program.display()),
        },
        None => println!("schedule: not installed"),
    }
    ExitCode::SUCCESS
}

async fn doctor(args: &[&str]) -> ExitCode {
    let Some((json, config)) = json_config_flags(args) else { return usage() };
    let path = match resolve_config(config) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::FAILURE;
        }
    };
    let mut failed = false;
    vaire::doctor::run(&path, &mut |c| {
        failed |= c.level == vaire::doctor::Level::Fail;
        if json {
            match serde_json::to_string(&c) {
                Ok(s) => println!("{s}"),
                Err(e) => eprintln!("error: {e}"),
            }
        } else {
            println!("{c}");
        }
    })
    .await;
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn init(args: &[&str]) -> ExitCode {
    let mut config = None;
    let mut force = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--force" => force = true,
            "--config" => match it.next() {
                Some(p) => config = Some(PathBuf::from(p)),
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    let result = resolve_config(config).and_then(|path| {
        vaire::init::write_template(&path, force)?;
        println!("wrote {}; fill in owner_name, owner_emails and notes_repo_path, then run `vaire doctor`", path.display());
        Ok(())
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn auth_granola() -> anyhow::Result<()> {
    vaire::auth::granola::sign_in().await?;
    println!("Granola: signed in");
    Ok(())
}

/// Asks for calendar access on macOS (the program that reads the calendar on schedule is the one
/// that asks). Touches neither the keychain nor the config.
fn auth_calendar() -> ExitCode {
    #[cfg(target_os = "macos")]
    {
        match vaire::calendar::eventkit::request_access_blocking() {
            Ok(true) => println!("Calendar: access granted"),
            Ok(false) => {
                println!("Calendar: access denied — allow Vairë in System Settings → Privacy & Security → Calendars");
                return ExitCode::FAILURE;
            }
            Err(e) => {
                eprintln!("error: {e:#}");
                return ExitCode::FAILURE;
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    println!("Calendar: no permission needed on this system");
    ExitCode::SUCCESS
}

async fn auth_google(config: Option<PathBuf>, client_file: Option<PathBuf>) -> anyhow::Result<()> {
    // The config is optional here: with none, the default client file location is used.
    let from_config = match config.or_else(vaire::config::default_config_path) {
        Some(p) if p.exists() => vaire::config::load_config(&p)?.google.client_file,
        _ => None,
    };
    let file = from_config
        .or_else(vaire::auth::google::default_client_file)
        .ok_or_else(|| anyhow::anyhow!("no Google client file location; set google.client_file in the config"))?;
    if let Some(src) = client_file {
        vaire::auth::google::install_client_file(&src, &file)?;
    }
    vaire::auth::google::sign_in(&file).await?;
    println!("Google: signed in");
    Ok(())
}

/// Stores or removes the Anthropic API key. Output and errors never contain the key.
fn auth_anthropic(remove: bool) -> anyhow::Result<()> {
    use std::io::IsTerminal;
    if remove {
        let removed = vaire::auth::anthropic::remove_key()?;
        println!("{}", if removed { "removed" } else { "no key stored" });
        return Ok(());
    }
    let raw = if std::io::stdin().is_terminal() {
        rpassword::prompt_password("Anthropic API key: ").map_err(|_| anyhow::anyhow!("could not read the API key"))?
    } else {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|_| anyhow::anyhow!("could not read the API key"))?;
        line
    };
    vaire::auth::anthropic::store_key(&raw)?;
    println!("stored");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_is_freed_only_when_this_process_is_alone_on_it() {
        // Task Scheduler: a console made for this process alone.
        assert!(owns_console_alone(1));
        // A terminal (the shell shares the console), or no console at all.
        assert!(!owns_console_alone(2));
        assert!(!owns_console_alone(0));
    }
}
