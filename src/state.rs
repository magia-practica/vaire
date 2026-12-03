//! Persistent run state (`.vaire/state.json`) and the fetch window (port of `vaire/state.py`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, SecondsFormat};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::model::SourceName;

pub const FIRST_RUN_HOURS: i64 = 24;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub path: String,
    /// `open` or `final`.
    pub status: String,
    pub end: DateTime<FixedOffset>,
    #[serde(default)]
    pub source_ids: BTreeMap<SourceName, String>,
    #[serde(default)]
    pub transcript_chars: Option<usize>,
    #[serde(default)]
    pub transcript_source: Option<SourceName>,
    #[serde(default)]
    pub extraction_hash: Option<String>,
    #[serde(default)]
    pub written_mtime: Option<i64>,
    #[serde(default)]
    pub complete: bool,
    /// sha256 of each source's notes as fetched (before demotion), from the run that last had
    /// them fresh; a kept section hashes as this, so keeping it doesn't re-extract.
    #[serde(default)]
    pub notes_hashes: BTreeMap<SourceName, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub last_successful_run: Option<DateTime<FixedOffset>>,
    pub backfill_cursor: Option<NaiveDate>,
    pub index: BTreeMap<String, IndexEntry>,
    pub source_reach: BTreeMap<SourceName, NaiveDate>,
    pub source_last_ok: BTreeMap<SourceName, DateTime<FixedOffset>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenEntry {
    pub key: String,
    pub path: String,
    pub end: DateTime<FixedOffset>,
    pub source_ids: BTreeMap<SourceName, String>,
    pub transcript_chars: Option<usize>,
    pub transcript_source: Option<SourceName>,
}

/// Upper bound of the backfill: the start of the recent window on the first
/// pass, afterwards the cursor day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackfillBefore {
    Instant(DateTime<FixedOffset>),
    Day(NaiveDate),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backfill {
    pub before: BackfillBefore,
    pub after: NaiveDate,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub since: DateTime<FixedOffset>,
    pub until: DateTime<FixedOffset>,
    pub open: Vec<OpenEntry>,
    pub backfill: Option<Backfill>,
}

fn iso(t: DateTime<FixedOffset>) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, false)
}

impl Window {
    pub fn open_keys(&self) -> Vec<String> {
        self.open.iter().map(|o| o.key.clone()).collect()
    }

    /// The JSON shape the Python `window` command printed.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        let backfill = self.backfill.map(|b| {
            let before = match b.before {
                BackfillBefore::Instant(t) => iso(t),
                BackfillBefore::Day(d) => d.format("%Y-%m-%d").to_string(),
            };
            json!({"before": before, "after": b.after.format("%Y-%m-%d").to_string(), "limit": b.limit})
        });
        let open: Vec<_> = self
            .open
            .iter()
            .map(|o| {
                json!({
                    "key": o.key, "path": o.path, "end": iso(o.end), "source_ids": o.source_ids,
                    "transcript_chars": o.transcript_chars, "transcript_source": o.transcript_source,
                })
            })
            .collect();
        json!({
            "since": iso(self.since), "until": iso(self.until),
            "open_keys": self.open_keys(), "open": open, "backfill": backfill,
        })
    }
}

fn state_path(root: &Path) -> PathBuf {
    root.join(".vaire").join("state.json")
}

pub fn load_state(root: &Path) -> Result<State> {
    let path = state_path(root);
    if !path.exists() {
        return Ok(State::default());
    }
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))
}

pub fn save_state(root: &Path, state: &State) -> Result<()> {
    let path = state_path(root);
    let dir = path.parent().expect("state path has a parent");
    std::fs::create_dir_all(dir)?;
    let mut text = serde_json::to_string_pretty(state)?;
    text.push('\n');
    let tmp = dir.join("state.json.tmp");
    let result = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.with_context(|| format!("cannot write {}", path.display()))
}

pub fn compute_window(state: &State, cfg: &Config, now: DateTime<FixedOffset>) -> Window {
    let since = match state.last_successful_run {
        None => now - Duration::hours(FIRST_RUN_HOURS),
        Some(last) => last - Duration::hours(cfg.overlap_hours as i64),
    };
    let backfill = match state.backfill_cursor {
        Some(c) if c <= cfg.backfill_start => None,
        cursor => Some(Backfill {
            before: cursor.map_or(BackfillBefore::Instant(since), BackfillBefore::Day),
            after: cfg.backfill_start,
            limit: cfg.backfill_batch_size,
        }),
    };
    let open = state
        .index
        .iter()
        .filter(|(_, e)| e.status == "open")
        .map(|(k, e)| OpenEntry {
            key: k.clone(),
            path: e.path.clone(),
            end: e.end,
            source_ids: e.source_ids.clone(),
            transcript_chars: e.transcript_chars,
            transcript_source: e.transcript_source,
        })
        .collect();
    Window { since, until: now, open, backfill }
}
