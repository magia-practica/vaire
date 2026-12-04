use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use chrono_tz::Tz;
use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{path}: cannot read config: {source}")]
    Read { path: String, source: std::io::Error },
    #[error("{path}: invalid TOML: {source}")]
    Parse { path: String, source: toml::de::Error },
    #[error("{path}: missing required key: {key}")]
    Missing { path: String, key: &'static str },
    #[error("timezone is not a valid zone: {0:?}")]
    BadTimezone(String),
    #[error("backfill_start is not a valid date: {0:?}")]
    BadBackfillStart(String),
    #[error("calendar.provider = \"eventkit\" is only available on macOS; use \"google\"")]
    EventKitUnsupported,
    #[error("extraction.mode must be \"claude\", \"api\" or \"off\", not {0:?}")]
    BadExtractionMode(String),
    #[error("schedule.interval_minutes must be 15, 30, 60, 120 or 240, not {0}")]
    BadInterval(u32),
}

/// The sync intervals `[schedule] interval_minutes` accepts.
pub const ALLOWED_INTERVALS: [u32; 5] = [15, 30, 60, 120, 240];

/// `[schedule]`: how often the scheduled sync runs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ScheduleConfig {
    pub interval_minutes: u32,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self { interval_minutes: 60 }
    }
}

/// EventKit exists only on macOS; choosing it elsewhere is a configuration error.
fn check_provider(kind: CalendarProviderKind, macos: bool) -> Result<(), ConfigError> {
    match kind {
        CalendarProviderKind::Eventkit if !macos => Err(ConfigError::EventKitUnsupported),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CalendarProviderKind {
    #[default]
    Google,
    Eventkit,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct CalendarConfig {
    pub provider: CalendarProviderKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SourceConfig {
    pub enabled: bool,
}

impl Default for SourceConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct YogurtConfig {
    pub enabled: bool,
    pub mcp_path: Option<PathBuf>,
}

impl Default for YogurtConfig {
    fn default() -> Self {
        Self { enabled: true, mcp_path: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct SourcesConfig {
    pub granola: SourceConfig,
    pub yogurt: YogurtConfig,
    pub gemini: SourceConfig,
    pub claude_meetings: SourceConfig,
}

/// How action items, decisions and deadlines are extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtractionMode {
    /// The Claude Code CLI (`runner`).
    #[default]
    Claude,
    /// The Anthropic API, with a key from the credential store.
    Api,
    /// No extraction.
    Off,
}

impl ExtractionMode {
    fn parse(s: &str) -> Result<Self, ConfigError> {
        match s {
            "claude" => Ok(Self::Claude),
            "api" => Ok(Self::Api),
            "off" => Ok(Self::Off),
            other => Err(ConfigError::BadExtractionMode(other.to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionConfig {
    pub mode: ExtractionMode,
    /// Applies only to `ExtractionMode::Claude`.
    pub runner: String,
    pub model: String,
}

impl Default for ExtractionConfig {
    fn default() -> Self {
        Self { mode: ExtractionMode::Claude, runner: "claude".into(), model: "claude-sonnet-5-5".into() }
    }
}

/// `[extraction]` as written; `mode` stays a string so an unknown value is a config error that
/// names the key rather than a generic TOML error.
#[derive(Deserialize)]
#[serde(default)]
struct RawExtraction {
    mode: Option<String>,
    runner: String,
    model: String,
}

impl Default for RawExtraction {
    fn default() -> Self {
        let d = ExtractionConfig::default();
        Self { mode: None, runner: d.runner, model: d.model }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct GoogleConfig {
    pub client_file: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub notes_repo_path: PathBuf,
    pub notes_folder: String,
    pub owner_name: String,
    pub owner_emails: Vec<String>,
    /// Short name used in attendance callouts. Unset or blank: the first word of `owner_name`.
    pub owner_display_name: Option<String>,
    pub timezone: Tz,
    pub backfill_start: NaiveDate,
    pub backfill_batch_size: u32,
    pub finalize_after_hours: u32,
    pub overlap_hours: u32,
    pub calendar: CalendarConfig,
    pub sources: SourcesConfig,
    pub extraction: ExtractionConfig,
    pub google: GoogleConfig,
    pub schedule: ScheduleConfig,
}

#[derive(Deserialize)]
struct Raw {
    notes_repo_path: Option<PathBuf>,
    notes_folder: Option<String>,
    owner_name: Option<String>,
    owner_emails: Option<Vec<String>>,
    owner_display_name: Option<String>,
    timezone: Option<String>,
    // A TOML date literal or a string.
    backfill_start: Option<toml::Value>,
    backfill_batch_size: Option<u32>,
    finalize_after_hours: Option<u32>,
    overlap_hours: Option<u32>,
    #[serde(default)]
    calendar: CalendarConfig,
    #[serde(default)]
    sources: SourcesConfig,
    #[serde(default)]
    extraction: RawExtraction,
    #[serde(default)]
    google: GoogleConfig,
    #[serde(default)]
    schedule: ScheduleConfig,
}

/// `~/.config/vaire/config.toml`; `%APPDATA%\vaire\config.toml` on Windows.
pub fn default_config_path() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "windows") {
        Some(var("APPDATA")?.join("vaire").join("config.toml"))
    } else {
        Some(var("HOME")?.join(".config/vaire/config.toml"))
    }
}

/// Expands a leading `~` (alone, or followed by `/`, or `\\` on Windows) to `home`. Anything else,
/// including `~user/…`, is returned as written, as is everything when there is no home directory.
fn expand_home_with(path: PathBuf, home: Option<&Path>) -> PathBuf {
    let (Some(home), Some(s)) = (home, path.to_str()) else { return path };
    if s == "~" {
        return home.to_path_buf();
    }
    let rest = s.strip_prefix("~/").or_else(|| if cfg!(windows) { s.strip_prefix("~\\") } else { None });
    match rest {
        Some(rest) => home.join(rest),
        None => path,
    }
}

fn expand_home(path: PathBuf) -> PathBuf {
    expand_home_with(path, dirs::home_dir().as_deref())
}

impl Config {
    /// The owner's short name for callouts: `owner_display_name` when set and not blank, else the
    /// first whitespace-separated word of `owner_name`.
    pub fn owner_short_name(&self) -> String {
        let display = self.owner_display_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
        display
            .or_else(|| self.owner_name.split_whitespace().next())
            .unwrap_or("")
            .to_string()
    }
}

pub fn load_config(path: &Path) -> Result<Config, ConfigError> {
    let p = path.display().to_string();
    let text = std::fs::read_to_string(path)
        .map_err(|source| ConfigError::Read { path: p.clone(), source })?;
    let raw: Raw = toml::from_str(&text)
        .map_err(|source| ConfigError::Parse { path: p.clone(), source })?;
    let missing = |key| ConfigError::Missing { path: p.clone(), key };

    let tz_name = raw.timezone.unwrap_or_else(|| "America/Los_Angeles".into());
    let timezone: Tz = tz_name.parse().map_err(|_| ConfigError::BadTimezone(tz_name))?;

    let backfill_start = match raw.backfill_start {
        None => NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        Some(v) => {
            let s = match v {
                toml::Value::String(s) => s,
                toml::Value::Datetime(d) => d.to_string(),
                other => other.to_string(),
            };
            NaiveDate::parse_from_str(&s, "%Y-%m-%d").map_err(|_| ConfigError::BadBackfillStart(s))?
        }
    };

    check_provider(raw.calendar.provider, cfg!(target_os = "macos"))?;
    if !ALLOWED_INTERVALS.contains(&raw.schedule.interval_minutes) {
        return Err(ConfigError::BadInterval(raw.schedule.interval_minutes));
    }

    // Path-valued keys accept a leading `~`. The runner is a command name or a path; only a
    // path form (`~/…`) changes.
    let mut sources = raw.sources;
    sources.yogurt.mcp_path = sources.yogurt.mcp_path.map(expand_home);
    let mut google = raw.google;
    google.client_file = google.client_file.map(expand_home);
    let mode = match raw.extraction.mode.as_deref() {
        None => ExtractionMode::Claude,
        Some(m) => ExtractionMode::parse(m)?,
    };
    let mut extraction = ExtractionConfig { mode, runner: raw.extraction.runner, model: raw.extraction.model };
    let runner = expand_home(PathBuf::from(&extraction.runner));
    if let Some(r) = runner.to_str() {
        extraction.runner = r.to_string();
    }

    Ok(Config {
        notes_repo_path: expand_home(raw.notes_repo_path.ok_or_else(|| missing("notes_repo_path"))?),
        notes_folder: raw.notes_folder.unwrap_or_else(|| "meetings".into()),
        owner_name: raw.owner_name.ok_or_else(|| missing("owner_name"))?,
        owner_emails: raw.owner_emails.ok_or_else(|| missing("owner_emails"))?,
        owner_display_name: raw.owner_display_name,
        timezone,
        backfill_start,
        backfill_batch_size: raw.backfill_batch_size.unwrap_or(20),
        finalize_after_hours: raw.finalize_after_hours.unwrap_or(48),
        overlap_hours: raw.overlap_hours.unwrap_or(6),
        calendar: raw.calendar,
        sources,
        extraction,
        google,
        schedule: raw.schedule,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use std::path::{Path, PathBuf};

    fn write(dir: &Path, text: &str) -> PathBuf {
        let p = dir.join("config.toml");
        std::fs::write(&p, text).unwrap();
        p
    }

    fn valid_text(overrides: &[(&str, Option<&str>)]) -> String {
        let mut values: Vec<(&str, Option<&str>)> = vec![
            ("notes_repo_path", Some("\"/tmp/notes\"")),
            ("notes_folder", Some("\"meetings\"")),
            ("backfill_start", Some("\"2026-01-01\"")),
            ("backfill_batch_size", Some("20")),
            ("finalize_after_hours", Some("48")),
            ("timezone", Some("\"America/Los_Angeles\"")),
            ("overlap_hours", Some("6")),
            ("owner_name", Some("\"Rodion Raskolnikov\"")),
            ("owner_emails", Some("[\"rodion.raskolnikov@example.com\"]")),
        ];
        for (k, v) in overrides {
            values.retain(|(key, _)| key != k);
            values.push((k, *v));
        }
        values
            .iter()
            .filter_map(|(k, v)| v.map(|v| format!("{k} = {v}")))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    #[test]
    fn test_load_config_reads_all_keys() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), &valid_text(&[]));
        let cfg = load_config(&p).unwrap();
        assert_eq!(cfg.notes_repo_path, PathBuf::from("/tmp/notes"));
        assert_eq!(cfg.notes_folder, "meetings");
        assert_eq!(cfg.backfill_start, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
        assert_eq!(cfg.backfill_batch_size, 20);
        assert_eq!(cfg.finalize_after_hours, 48);
        assert_eq!(cfg.timezone, chrono_tz::America::Los_Angeles);
        assert_eq!(cfg.owner_name, "Rodion Raskolnikov");
        assert_eq!(cfg.owner_emails, vec!["rodion.raskolnikov@example.com".to_string()]);
        assert_eq!(cfg.overlap_hours, 6);
    }

    #[test]
    fn test_missing_key_raises() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), &valid_text(&[("notes_repo_path", None)]));
        let err = load_config(&p).unwrap_err();
        assert!(err.to_string().contains("notes_repo_path"), "{err}");
        let p = write(d.path(), &valid_text(&[("owner_name", None)]));
        assert!(load_config(&p).unwrap_err().to_string().contains("owner_name"));
        let p = write(d.path(), &valid_text(&[("owner_emails", None)]));
        assert!(load_config(&p).unwrap_err().to_string().contains("owner_emails"));
    }

    #[test]
    fn test_owner_short_name_defaults_to_first_word() {
        let d = tempfile::tempdir().unwrap();
        let cfg = load_config(&write(d.path(), &valid_text(&[]))).unwrap();
        assert_eq!(cfg.owner_display_name, None);
        assert_eq!(cfg.owner_short_name(), "Rodion");
        let cfg = load_config(&write(d.path(), &valid_text(&[("owner_display_name", Some("\"   \""))]))).unwrap();
        assert_eq!(cfg.owner_short_name(), "Rodion", "blank falls back");
    }

    #[test]
    fn test_owner_display_name_overrides() {
        let d = tempfile::tempdir().unwrap();
        let cfg = load_config(&write(d.path(), &valid_text(&[("owner_display_name", Some("\"Rodya\""))]))).unwrap();
        assert_eq!(cfg.owner_short_name(), "Rodya");
    }

    #[test]
    fn test_bad_timezone_raises() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), &valid_text(&[("timezone", Some("\"Mars/Base\""))]));
        let err = load_config(&p).unwrap_err();
        assert!(err.to_string().contains("timezone"), "{err}");
    }

    #[test]
    fn test_backfill_start_accepts_toml_date() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), &valid_text(&[("backfill_start", Some("2026-03-04"))]));
        let cfg = load_config(&p).unwrap();
        assert_eq!(cfg.backfill_start, NaiveDate::from_ymd_opt(2026, 3, 4).unwrap());
    }

    #[test]
    fn defaults_applied() {
        let d = tempfile::tempdir().unwrap();
        let p = write(
            d.path(),
            "owner_name = \"K\"\nowner_emails = [\"k@x.com\"]\nnotes_repo_path = \"/n\"\n",
        );
        let cfg = load_config(&p).unwrap();
        assert_eq!(cfg.notes_folder, "meetings");
        assert_eq!(cfg.backfill_start, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
        assert_eq!(cfg.backfill_batch_size, 20);
        assert_eq!(cfg.finalize_after_hours, 48);
        assert_eq!(cfg.overlap_hours, 6);
        assert_eq!(cfg.timezone, chrono_tz::America::Los_Angeles);
        assert_eq!(cfg.calendar.provider, CalendarProviderKind::Google);
        assert!(cfg.sources.granola.enabled);
        assert!(cfg.sources.yogurt.enabled);
        assert!(cfg.sources.gemini.enabled);
        assert!(cfg.sources.claude_meetings.enabled);
        assert_eq!(cfg.sources.yogurt.mcp_path, None);
        assert_eq!(cfg.extraction.runner, "claude");
        assert_eq!(cfg.extraction.model, "claude-sonnet-5-5");
        assert_eq!(cfg.google.client_file, None);
    }

    #[test]
    fn interval_defaults_to_60() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), &valid_text(&[]));
        assert_eq!(load_config(&p).unwrap().schedule.interval_minutes, 60);
        assert_eq!(ScheduleConfig::default().interval_minutes, 60);
    }

    #[test]
    fn interval_120_parses() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), &format!("{}[schedule]\ninterval_minutes = 120\n", valid_text(&[])));
        assert_eq!(load_config(&p).unwrap().schedule.interval_minutes, 120);
    }

    #[test]
    fn interval_45_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), &format!("{}[schedule]\ninterval_minutes = 45\n", valid_text(&[])));
        let err = load_config(&p).unwrap_err();
        assert!(matches!(err, ConfigError::BadInterval(45)), "{err:?}");
        assert_eq!(err.to_string(), "schedule.interval_minutes must be 15, 30, 60, 120 or 240, not 45");
    }

    #[test]
    fn sections_override_defaults() {
        let d = tempfile::tempdir().unwrap();
        let text = format!(
            "{}[calendar]\nprovider = \"eventkit\"\n[sources.yogurt]\nenabled = false\nmcp_path = \"/bin/yogurt\"\n[extraction]\nrunner = \"x\"\nmodel = \"m\"\n[google]\nclient_file = \"/g.json\"\n",
            valid_text(&[])
        );
        // The [calendar] section overrides the default provider on every OS...
        let raw: Raw = toml::from_str(&text).unwrap();
        assert_eq!(raw.calendar.provider, CalendarProviderKind::Eventkit);
        // ...but load_config rejects EventKit off macOS (`load_config_applies_platform_check`),
        // so the other sections are checked through load_config without it there.
        let text = if cfg!(target_os = "macos") { text } else { text.replace("provider = \"eventkit\"\n", "") };
        let p = write(d.path(), &text);
        let cfg = load_config(&p).unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(cfg.calendar.provider, CalendarProviderKind::Eventkit);
        }
        assert!(!cfg.sources.yogurt.enabled);
        assert_eq!(cfg.sources.yogurt.mcp_path, Some(PathBuf::from("/bin/yogurt")));
        assert!(cfg.sources.granola.enabled);
        assert_eq!(cfg.extraction.runner, "x");
        assert_eq!(cfg.google.client_file, Some(PathBuf::from("/g.json")));
    }

    #[test]
    fn expand_home_handles_leading_tilde_only() {
        let home = Path::new("/home/k");
        let e = |s: &str| expand_home_with(PathBuf::from(s), Some(home));
        assert_eq!(e("~"), PathBuf::from("/home/k"));
        assert_eq!(e("~/src/notes"), home.join("src/notes"));
        assert_eq!(e("/abs/~/x"), PathBuf::from("/abs/~/x"));
        assert_eq!(e("~other/x"), PathBuf::from("~other/x"));
        assert_eq!(e("rel/x"), PathBuf::from("rel/x"));
        // No home directory: left as written.
        assert_eq!(expand_home_with(PathBuf::from("~/x"), None), PathBuf::from("~/x"));
    }

    #[cfg(windows)]
    #[test]
    fn expand_home_accepts_a_backslash_on_windows() {
        let home = Path::new(r"C:\Users\k");
        assert_eq!(expand_home_with(PathBuf::from(r"~\notes"), Some(home)), home.join("notes"));
    }

    #[test]
    fn load_config_expands_tilde_in_path_keys() {
        let d = tempfile::tempdir().unwrap();
        let text = format!(
            "{}[sources.yogurt]\nmcp_path = \"~/bin/yogurt-mcp\"\n[google]\nclient_file = \"~/.config/vaire/g.json\"\n[extraction]\nrunner = \"~/bin/claude\"\n",
            valid_text(&[("notes_repo_path", Some("\"~/src/notes\""))])
        );
        let cfg = load_config(&write(d.path(), &text)).unwrap();
        let home = dirs::home_dir().unwrap();
        assert_eq!(cfg.notes_repo_path, home.join("src/notes"));
        assert_eq!(cfg.sources.yogurt.mcp_path, Some(home.join("bin/yogurt-mcp")));
        assert_eq!(cfg.google.client_file, Some(home.join(".config/vaire/g.json")));
        assert_eq!(PathBuf::from(&cfg.extraction.runner), home.join("bin/claude"));
        // A bare command name is not a path and stays as written.
        let cfg = load_config(&write(d.path(), &valid_text(&[]))).unwrap();
        assert_eq!(cfg.extraction.runner, "claude");
    }

    #[test]
    fn mode_defaults_to_claude() {
        let d = tempfile::tempdir().unwrap();
        let cfg = load_config(&write(d.path(), &valid_text(&[]))).unwrap();
        assert_eq!(cfg.extraction.mode, ExtractionMode::Claude);
    }

    #[test]
    fn mode_api_and_off_parse() {
        let d = tempfile::tempdir().unwrap();
        for (text, want) in [("api", ExtractionMode::Api), ("off", ExtractionMode::Off), ("claude", ExtractionMode::Claude)] {
            let t = format!("{}[extraction]\nmode = \"{text}\"\n", valid_text(&[]));
            assert_eq!(load_config(&write(d.path(), &t)).unwrap().extraction.mode, want);
        }
    }

    #[test]
    fn unknown_mode_is_an_error_naming_the_key() {
        let d = tempfile::tempdir().unwrap();
        let t = format!("{}[extraction]\nmode = \"gpt\"\n", valid_text(&[]));
        let err = load_config(&write(d.path(), &t)).unwrap_err();
        assert!(err.to_string().contains("extraction.mode"), "{err}");
    }

    #[test]
    fn eventkit_provider_is_a_config_error_off_macos() {
        assert!(check_provider(CalendarProviderKind::Google, false).is_ok());
        assert!(check_provider(CalendarProviderKind::Eventkit, true).is_ok());
        let e = check_provider(CalendarProviderKind::Eventkit, false).unwrap_err();
        assert!(matches!(e, ConfigError::EventKitUnsupported));
        assert!(e.to_string().contains("eventkit"));
    }

    #[test]
    fn load_config_applies_platform_check() {
        let d = tempfile::tempdir().unwrap();
        let text = format!("{}[calendar]\nprovider = \"eventkit\"\n", valid_text(&[]));
        let r = load_config(&write(d.path(), &text));
        assert_eq!(r.is_ok(), cfg!(target_os = "macos"));
    }
}
