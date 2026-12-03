//! `vaire init`: a commented `config.toml` with the defaults and the required keys blank.

use std::path::Path;

use anyhow::{bail, Context, Result};

const TEMPLATE: &str = r#"# Vairë configuration. Fill in the three required keys, then run `vaire doctor`.

# ---- Required -------------------------------------------------------------
# Your name and email addresses as they appear on your calendar and in your notes.
owner_name = ""
owner_emails = []
# The git checkout of your notes repository (it needs a remote to push to).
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

[sources.claude_meetings]
enabled = true

# ---- Extraction -----------------------------------------------------------
[extraction]
# The command that runs the model (the Claude Code CLI).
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

/// Writes the template; refuses to replace an existing file unless `force`.
pub fn write_template(path: &Path, force: bool) -> Result<()> {
    if path.exists() && !force {
        bail!("{} already exists; use --force to overwrite it", path.display());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    std::fs::write(path, template()).with_context(|| format!("cannot write {}", path.display()))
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
        // Filled in, every other key spelled out equals the built-in defaults.
        let filled = t
            .replace("\nowner_name = \"\"\n", "\nowner_name = \"K\"\n")
            .replace("\nowner_emails = []\n", "\nowner_emails = [\"k@x.com\"]\n")
            .replace("\nnotes_repo_path = \"\"\n", "\nnotes_repo_path = \"/n\"\n");
        let p = d.path().join("config.toml");
        std::fs::write(&p, filled).unwrap();
        assert_eq!(load_config(&p).unwrap(), load_config(&minimal(d.path())).unwrap());
    }

    #[test]
    fn write_template_creates_parents_and_refuses_overwrite() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/config.toml");
        write_template(&p, false).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), template());
        std::fs::write(&p, "mine").unwrap();
        let e = write_template(&p, false).unwrap_err().to_string();
        assert!(e.contains("already exists") && e.contains("--force"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "mine");
        write_template(&p, true).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), template());
    }

    #[test]
    fn client_file_comment_matches_the_code() {
        let t = template();
        assert!(!t.contains("next to this file"), "{t}");
        assert!(t.contains("regardless of where this file is"), "{t}");
    }
}
