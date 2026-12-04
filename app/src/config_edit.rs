//! Edits `config.toml` for the setup wizard and Settings without losing the person's comments,
//! key order or unknown keys.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table, Value};

/// The settings the GUI edits. `None` means "leave the file as it is".
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct ConfigFields {
    pub owner_name: Option<String>,
    pub owner_emails: Option<Vec<String>>,
    pub owner_display_name: Option<String>,
    pub notes_repo_path: Option<PathBuf>,
    pub timezone: Option<String>,
    pub calendar_provider: Option<String>,
    pub granola: Option<bool>,
    pub gemini: Option<bool>,
    pub yogurt: Option<bool>,
    pub claude_meetings: Option<bool>,
    pub extraction_mode: Option<String>,
    pub google_client_file: Option<PathBuf>,
    pub interval_minutes: Option<u32>,
}

/// Sets `item[key]` to `new`, keeping the old value's comments and spacing when it had one.
/// Does the value already in the file mean `new`? Arrays compare by element, so layout is
/// irrelevant; with `is_path` a leading `~` in the file's text counts as the home folder.
fn same_value(old: &Value, new: &Value, is_path: bool) -> bool {
    match (old, new) {
        (Value::String(o), Value::String(n)) => {
            o.value() == n.value()
                || (is_path && expand_home(o.value()).is_some_and(|e| e == *n.value()))
        }
        (Value::Integer(o), Value::Integer(n)) => o.value() == n.value(),
        (Value::Boolean(o), Value::Boolean(n)) => o.value() == n.value(),
        (Value::Array(o), Value::Array(n)) => {
            o.len() == n.len() && o.iter().zip(n.iter()).all(|(a, b)| same_value(a, b, false))
        }
        _ => false,
    }
}

/// `~` or `~/rest` with the home folder substituted, as `load_config` reads it.
fn expand_home(s: &str) -> Option<String> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)?;
    let rest = s.strip_prefix("~/").or_else(|| {
        if cfg!(windows) {
            s.strip_prefix("~\\")
        } else {
            None
        }
    });
    let p = match (s, rest) {
        ("~", _) => home,
        (_, Some(r)) => home.join(r),
        _ => return None,
    };
    p.to_str().map(str::to_string)
}

/// Sets `table[key]` to `new` unless the file already says the same thing. A key that is absent
/// is also left absent when `new` is the default `load_config` would use anyway.
fn set_value_as(
    table: &mut Table,
    key: &str,
    mut new: Value,
    is_path: bool,
    default: Option<Value>,
) {
    match table.get_mut(key) {
        Some(item) if item.is_value() => {
            if item
                .as_value()
                .is_some_and(|old| same_value(old, &new, is_path))
            {
                return;
            }
            // Replace in place: re-inserting would drop the comment lines above the key.
            if let Some(old) = item.as_value() {
                *new.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(new);
        }
        _ => {
            if table.get(key).is_none() && default.is_some_and(|d| same_value(&d, &new, false)) {
                return;
            }
            table.insert(key, Item::Value(new));
        }
    }
}

fn set_value(table: &mut Table, key: &str, new: Value) {
    set_value_as(table, key, new, false, None)
}

/// The table at `name` under `parent`, created when missing. A key of another type is an error.
fn table_mut<'a>(parent: &'a mut Table, name: &str) -> Result<&'a mut Table> {
    if !parent.contains_key(name) {
        let mut t = Table::new();
        // No bare `[sources]` header when only `[sources.granola]` is written.
        t.set_implicit(true);
        parent.insert(name, Item::Table(t));
    }
    parent[name]
        .as_table_mut()
        .with_context(|| format!("`{name}` in config.toml is not a table"))
}

fn path_str(p: &Path) -> Result<&str> {
    p.to_str().context("path is not valid UTF-8")
}

/// Applies the `Some` fields to `text`, leaving every other byte as it was.
pub fn apply_fields(text: &str, f: &ConfigFields) -> Result<String> {
    let mut doc: DocumentMut = text.parse().context("config.toml is not valid TOML")?;
    let root = doc.as_table_mut();

    if let Some(v) = &f.owner_name {
        set_value(root, "owner_name", v.as_str().into());
    }
    if let Some(v) = &f.owner_emails {
        set_value(root, "owner_emails", v.iter().map(String::as_str).collect());
    }
    if let Some(v) = &f.owner_display_name {
        set_value_as(
            root,
            "owner_display_name",
            v.as_str().into(),
            false,
            Some("".into()),
        );
    }
    if let Some(v) = &f.notes_repo_path {
        set_value_as(root, "notes_repo_path", path_str(v)?.into(), true, None);
    }
    if let Some(v) = &f.timezone {
        set_value_as(
            root,
            "timezone",
            v.as_str().into(),
            false,
            Some("America/Los_Angeles".into()),
        );
    }
    if let Some(v) = &f.calendar_provider {
        set_value_as(
            table_mut(root, "calendar")?,
            "provider",
            v.as_str().into(),
            false,
            Some("google".into()),
        );
    }
    let sources = [
        ("granola", f.granola),
        ("gemini", f.gemini),
        ("yogurt", f.yogurt),
        ("claude_meetings", f.claude_meetings),
    ];
    for (name, enabled) in sources {
        if let Some(on) = enabled {
            let all = table_mut(root, "sources")?;
            set_value_as(
                table_mut(all, name)?,
                "enabled",
                on.into(),
                false,
                Some(true.into()),
            );
        }
    }
    if let Some(v) = &f.extraction_mode {
        set_value_as(
            table_mut(root, "extraction")?,
            "mode",
            v.as_str().into(),
            false,
            Some("claude".into()),
        );
    }
    if let Some(v) = &f.google_client_file {
        set_value_as(
            table_mut(root, "google")?,
            "client_file",
            path_str(v)?.into(),
            true,
            None,
        );
    }
    if let Some(v) = f.interval_minutes {
        set_value_as(
            table_mut(root, "schedule")?,
            "interval_minutes",
            i64::from(v).into(),
            false,
            Some(60i64.into()),
        );
    }
    Ok(doc.to_string())
}

/// The commented template with `f` applied.
pub fn new_config(f: &ConfigFields) -> Result<String> {
    apply_fields(&vaire::init::template(), f)
}

/// Every editable setting of a loaded config, for prefilling the forms.
pub fn fields_from(cfg: &vaire::config::Config) -> ConfigFields {
    use vaire::config::{CalendarProviderKind, ExtractionMode};
    ConfigFields {
        owner_name: Some(cfg.owner_name.clone()),
        owner_emails: Some(cfg.owner_emails.clone()),
        owner_display_name: Some(cfg.owner_display_name.clone().unwrap_or_default()),
        notes_repo_path: Some(cfg.notes_repo_path.clone()),
        timezone: Some(cfg.timezone.name().to_string()),
        calendar_provider: Some(
            match cfg.calendar.provider {
                CalendarProviderKind::Google => "google",
                CalendarProviderKind::Eventkit => "eventkit",
            }
            .into(),
        ),
        granola: Some(cfg.sources.granola.enabled),
        gemini: Some(cfg.sources.gemini.enabled),
        yogurt: Some(cfg.sources.yogurt.enabled),
        claude_meetings: Some(cfg.sources.claude_meetings.enabled),
        extraction_mode: Some(
            match cfg.extraction.mode {
                ExtractionMode::Claude => "claude",
                ExtractionMode::Api => "api",
                ExtractionMode::Off => "off",
            }
            .into(),
        ),
        google_client_file: cfg.google.client_file.clone(),
        interval_minutes: Some(cfg.schedule.interval_minutes),
    }
}

/// Writes `text` beside `path`, checks that `vaire` accepts it, then renames it over `path`.
/// On any failure the temp file is removed and `path` is untouched.
pub fn save_validated(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("toml.new");
    let result = (|| -> Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).context("cannot create the config folder")?;
        }
        std::fs::write(&tmp, text).context("cannot write the new config")?;
        vaire::config::load_config(&tmp).map_err(|e| anyhow::anyhow!("{e}"))?;
        std::fs::rename(&tmp, path).context("cannot replace config.toml")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// The system's IANA time zone, or `UTC` when it cannot be read.
pub fn system_timezone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAND_EDITED: &str = r#"# my config, hand edited
owner_name = "Sonia Marmeladova"
owner_emails = ["sonia.marmeladova@example.com"]
notes_repo_path = "/tmp/notes"
future_key = 1  # added by a newer version

[sources.granola]
enabled = true # keep

[schedule]
# every two hours
interval_minutes = 120 # trailing

[unknown_table]
x = "y"

[calendar]
provider = "google"
"#;

    fn minimal_fields(path: &str) -> ConfigFields {
        ConfigFields {
            owner_name: Some("Sonia Marmeladova".into()),
            owner_emails: Some(vec!["sonia.marmeladova@example.com".into()]),
            notes_repo_path: Some(PathBuf::from(path)),
            ..Default::default()
        }
    }

    #[test]
    fn apply_keeps_comments_and_unknown_keys() {
        let f = ConfigFields {
            interval_minutes: Some(30),
            ..Default::default()
        };
        let out = apply_fields(HAND_EDITED, &f).unwrap();
        assert_eq!(
            out,
            HAND_EDITED.replace("interval_minutes = 120", "interval_minutes = 30")
        );
    }

    #[test]
    fn apply_with_unchanged_fields_is_byte_identical() {
        let input = "owner_name = 'Sonia Marmeladova'\nowner_emails = [\n  \"sonia.marmeladova@example.com\",\n  \"sonia@example.org\",\n]\nnotes_repo_path = \"~/notes\"\n\n[schedule]\ninterval_minutes = 120\n";
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, input).unwrap();
        let mut f = fields_from(&vaire::config::load_config(&p).unwrap());
        f.interval_minutes = Some(30);
        let out = apply_fields(input, &f).unwrap();
        assert_eq!(
            out,
            input.replace("interval_minutes = 120", "interval_minutes = 30")
        );
    }

    #[test]
    fn template_config_passes_through_unchanged() {
        // What Settings does on Save without edits: the loaded fields, applied back.
        let text = new_config(&minimal_fields("/tmp/n")).unwrap();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, &text).unwrap();
        let f = fields_from(&vaire::config::load_config(&p).unwrap());
        assert_eq!(apply_fields(&text, &f).unwrap(), text);
    }

    #[test]
    fn apply_creates_missing_tables() {
        let f = ConfigFields {
            extraction_mode: Some("off".into()),
            claude_meetings: Some(false),
            google_client_file: Some(PathBuf::from("/tmp/client.json")),
            ..Default::default()
        };
        let out = apply_fields("owner_name = \"Sonia Marmeladova\"\n", &f).unwrap();
        assert!(!out.contains("[sources]\n"), "{out}");
        let doc: toml_edit::DocumentMut = out.parse().unwrap();
        assert_eq!(doc["extraction"]["mode"].as_str(), Some("off"));
        assert_eq!(
            doc["sources"]["claude_meetings"]["enabled"].as_bool(),
            Some(false)
        );
        assert_eq!(
            doc["google"]["client_file"].as_str(),
            Some("/tmp/client.json")
        );
    }

    #[test]
    fn notes_path_with_spaces_and_diacritics_roundtrips() {
        let notes = "/Users/sonia/Мои заметки/Vairë notes";
        let text = new_config(&minimal_fields(notes)).unwrap();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, text).unwrap();
        let cfg = vaire::config::load_config(&p).unwrap();
        assert_eq!(cfg.notes_repo_path, PathBuf::from(notes));
    }

    #[test]
    fn new_config_uses_given_timezone() {
        let f = ConfigFields {
            timezone: Some("Europe/Lisbon".into()),
            ..minimal_fields("/tmp/n")
        };
        let text = new_config(&f).unwrap();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, text).unwrap();
        let cfg = vaire::config::load_config(&p).unwrap();
        assert_eq!(cfg.timezone.name(), "Europe/Lisbon");
    }

    #[test]
    fn fields_from_prefills_everything() {
        let text = new_config(&minimal_fields("/tmp/n")).unwrap();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, text).unwrap();
        let f = fields_from(&vaire::config::load_config(&p).unwrap());
        assert_eq!(f.owner_name.as_deref(), Some("Sonia Marmeladova"));
        assert_eq!(f.interval_minutes, Some(60));
        assert_eq!(f.extraction_mode.as_deref(), Some("claude"));
        assert_eq!(f.claude_meetings, Some(false));
        assert_eq!(f.calendar_provider.as_deref(), Some("google"));
    }

    #[test]
    fn save_validated_rejects_bad_interval_and_keeps_old_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        let good = apply_fields(HAND_EDITED, &ConfigFields::default()).unwrap();
        std::fs::write(&p, &good).unwrap();
        let bad = apply_fields(
            HAND_EDITED,
            &ConfigFields {
                interval_minutes: Some(45),
                ..Default::default()
            },
        )
        .unwrap();
        let err = save_validated(&p, &bad).unwrap_err();
        assert!(err.to_string().contains("interval_minutes"), "{err}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), good);
        assert!(!p.with_extension("toml.new").exists());
    }

    #[test]
    fn save_validated_replaces_file_when_valid() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, HAND_EDITED).unwrap();
        let ok = apply_fields(
            HAND_EDITED,
            &ConfigFields {
                interval_minutes: Some(15),
                ..Default::default()
            },
        )
        .unwrap();
        save_validated(&p, &ok).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), ok);
        assert!(!p.with_extension("toml.new").exists());
    }

    #[test]
    fn system_timezone_is_never_empty() {
        assert!(!system_timezone().is_empty());
    }
}
