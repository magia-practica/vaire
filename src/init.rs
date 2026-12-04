//! `vaire init`: a commented `config.toml` with the defaults and the required keys blank.

use std::path::Path;

use anyhow::{bail, Context, Result};

const TEMPLATE: &str = r#"# Vairë configuration. Fill in the three required keys, then run `vaire doctor`.

# ---- Required -------------------------------------------------------------
# Your name and email addresses as they appear on your calendar and in your notes.
owner_name = ""
owner_emails = []
# Optional: the short name used in attendance callouts, e.g. "Rodion was not present".
# Default: the first word of owner_name.
# owner_display_name = ""
# The folder for your notes. It can be a git repository, but doesn't have to be.
# Paths in this file may start with ~ for your home folder, e.g. "~/src/notes".
notes_repo_path = ""

# ---- Notes ----------------------------------------------------------------
# Folder inside the notes repository that holds one markdown file per meeting.
notes_folder = "meetings"
# IANA time zone used for file names and day boundaries.
timezone = "America/Los_Angeles"
# Meetings before this date are not backfilled.
backfill_start = "2026-01-01"
# Older meetings backfilled per run, newest first.
backfill_batch_size = 20
# A meeting's file is frozen this many hours after it ends (once every source has answered).
finalize_after_hours = 48
# Each run re-reads this many hours before the last successful run.
overlap_hours = 6

# ---- Schedule -------------------------------------------------------------
# How often the scheduled sync runs, in minutes: 15, 30, 60, 120 or 240.
# Run `vaire install-schedule` again after changing it.
[schedule]
interval_minutes = 60

# ---- Calendar -------------------------------------------------------------
[calendar]
# "google" (any OS) or "eventkit" (macOS only; needs the signed Vaire.app).
provider = "google"

# ---- Sources --------------------------------------------------------------
[sources.granola]
enabled = true

[sources.yogurt]
# Set to false if Yogurt is not installed.
enabled = true
# Where yogurt-mcp lives, when it is not in the default location.
# mcp_path = "/Applications/Yogurt.app/Contents/Resources/bin/yogurt-mcp"

[sources.gemini]
enabled = true

# Needs the cloud exporter (cloud/claude-meetings.md) and a notes folder that is a git repository with a remote.
[sources.claude_meetings]
enabled = false

# ---- Extraction -----------------------------------------------------------
[extraction]
# How action items, decisions and deadlines are extracted: "claude" (the Claude Code CLI), "api" (an Anthropic API key stored with `vaire auth anthropic`) or "off".
mode = "claude"
# The command that runs the model. Applies only to mode = "claude".
runner = "claude"
model = "claude-sonnet-5-5"

# ---- Google ---------------------------------------------------------------
[google]
# OAuth client file for `vaire auth google`.
# Default: ~/.config/vaire/google-client.json (%APPDATA%\vaire\ on Windows), regardless of where this file is.
# An absolute path; a leading ~ means your home folder.
# client_file = "~/.config/vaire/google-client.json"
"#;

pub fn template() -> String {
    TEMPLATE.to_string()
}

/// The macOS account's full name (`id -F`); `None` on other platforms or when the lookup fails.
pub fn account_full_name() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("id").arg("-F").output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

/// The template with `owner_name` pre-filled when `name` is given.
fn template_with_owner(name: Option<&str>) -> String {
    let t = template();
    match name {
        Some(n) => {
            let quoted = toml::Value::String(n.to_string()).to_string();
            t.replacen("\nowner_name = \"\"\n", &format!("\nowner_name = {quoted}\n"), 1)
        }
        None => t,
    }
}

/// Writes the template, with `owner_name` pre-filled from the account's full name when known;
/// refuses to replace an existing file unless `force`.
pub fn write_template(path: &Path, force: bool) -> Result<()> {
    write_template_with(path, force, account_full_name)
}

fn write_template_with(path: &Path, force: bool, owner_lookup: impl FnOnce() -> Option<String>) -> Result<()> {
    if path.exists() && !force {
        bail!("{} already exists; use --force to overwrite it", path.display());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    std::fs::write(path, template_with_owner(owner_lookup().as_deref())).with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_config;

    fn minimal(dir: &Path) -> std::path::PathBuf {
        let p = dir.join("min.toml");
        std::fs::write(&p, "owner_name = \"K\"\nowner_emails = [\"k@x.com\"]\nnotes_repo_path = \"/n\"\n").unwrap();
        p
    }

    #[test]
    fn init_writes_defaults() {
        let d = tempfile::tempdir().unwrap();
        let t = template();
        // Required keys are blank in the template.
        assert!(t.contains("\nowner_name = \"\"\n"), "{t}");
        assert!(t.contains("\nowner_emails = []\n"));
        assert!(t.contains("\nnotes_repo_path = \"\"\n"));
        assert!(t.contains("[schedule]\ninterval_minutes = 60"), "{t}");
        // Filled in, every other key spelled out equals the built-in defaults.
        let filled = t
            .replace("\nowner_name = \"\"\n", "\nowner_name = \"K\"\n")
            .replace("\nowner_emails = []\n", "\nowner_emails = [\"k@x.com\"]\n")
            .replace("\nnotes_repo_path = \"\"\n", "\nnotes_repo_path = \"/n\"\n");
        let p = d.path().join("config.toml");
        std::fs::write(&p, filled).unwrap();
        // The one deliberate difference: the template ships Claude Meetings off (it needs a git remote).
        let mut cfg = load_config(&p).unwrap();
        assert!(!cfg.sources.claude_meetings.enabled);
        cfg.sources.claude_meetings.enabled = true;
        assert_eq!(cfg, load_config(&minimal(d.path())).unwrap());
    }

    #[test]
    fn write_template_creates_parents_and_refuses_overwrite() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/config.toml");
        write_template_with(&p, false, || None).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), template());
        std::fs::write(&p, "mine").unwrap();
        let e = write_template_with(&p, false, || None).unwrap_err().to_string();
        assert!(e.contains("already exists") && e.contains("--force"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "mine");
        write_template_with(&p, true, || None).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), template());
    }

    #[test]
    fn owner_name_is_prefilled_from_the_lookup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        write_template_with(&p, false, || Some("Rodion \"Rodya\" Raskolnikov".to_string())).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("\nowner_name = \"\"\n"), "{text}");
        let filled = text
            .replace("\nowner_emails = []\n", "\nowner_emails = [\"rodion.raskolnikov@example.com\"]\n")
            .replace("\nnotes_repo_path = \"\"\n", "\nnotes_repo_path = \"/n\"\n");
        std::fs::write(&p, filled).unwrap();
        assert_eq!(load_config(&p).unwrap().owner_name, "Rodion \"Rodya\" Raskolnikov");
    }

    #[test]
    fn owner_name_stays_blank_when_the_lookup_fails() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        write_template_with(&p, false, || None).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains("\nowner_name = \"\"\n"));
    }

    #[test]
    fn template_disables_claude_meetings_and_documents_modes() {
        let t = template();
        assert!(t.contains("mode = \"claude\""), "{t}");
        assert!(t.contains("[sources.claude_meetings]\nenabled = false"), "{t}");
        let filled = t
            .replace("\nowner_name = \"\"\n", "\nowner_name = \"K\"\n")
            .replace("\nowner_emails = []\n", "\nowner_emails = [\"k@x.com\"]\n")
            .replace("\nnotes_repo_path = \"\"\n", "\nnotes_repo_path = \"/n\"\n");
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, filled).unwrap();
        let cfg = load_config(&p).unwrap();
        assert_eq!(cfg.extraction.mode, crate::config::ExtractionMode::Claude);
        assert!(!cfg.sources.claude_meetings.enabled);
    }

    #[test]
    fn client_file_comment_matches_the_code() {
        let t = template();
        assert!(!t.contains("next to this file"), "{t}");
        assert!(t.contains("regardless of where this file is"), "{t}");
    }
}
