//! The app's own small preferences, kept in `<state dir>/menubar.json`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

const FILE: &str = "menubar.json";

#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
struct Prefs {
    /// The scheduled program the person chose to keep when offered the bundled one.
    #[serde(default)]
    declined_schedule_program: Option<PathBuf>,
}

fn load(state_dir: &Path) -> Prefs {
    std::fs::read_to_string(state_dir.join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Remembers that the person declined to switch the schedule away from `program`.
pub fn decline_schedule_prompt(state_dir: &Path, program: &Path) -> Result<()> {
    let mut prefs = load(state_dir);
    prefs.declined_schedule_program = Some(program.to_path_buf());
    std::fs::create_dir_all(state_dir)?;
    let tmp = state_dir.join(format!("{FILE}.new"));
    std::fs::write(&tmp, serde_json::to_string_pretty(&prefs)?)?;
    std::fs::rename(&tmp, state_dir.join(FILE))?;
    Ok(())
}

/// Was the prompt about `program` declined? A different program asks again.
pub fn schedule_prompt_declined(state_dir: &Path, program: &Path) -> bool {
    load(state_dir).declined_schedule_program.as_deref() == Some(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declined_prompt_is_remembered_per_program() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (Path::new("/a/vaire"), Path::new("/b/vaire"));
        assert!(!schedule_prompt_declined(dir.path(), a));
        decline_schedule_prompt(dir.path(), a).unwrap();
        assert!(schedule_prompt_declined(dir.path(), a));
        assert!(!schedule_prompt_declined(dir.path(), b));
        // A new state dir that does not exist yet is created on write.
        let nested = dir.path().join("new/state");
        decline_schedule_prompt(&nested, b).unwrap();
        assert!(schedule_prompt_declined(&nested, b));
        // Garbage in the file means nothing was declined, not a panic.
        std::fs::write(nested.join(FILE), "{ not json").unwrap();
        assert!(!schedule_prompt_declined(&nested, b));
    }
}
