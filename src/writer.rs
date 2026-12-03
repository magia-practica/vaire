//! Writes one rendered meeting into the notes repo (port of `_render_one` and its
//! helpers from `vaire/cli.py`), keeping the state index in step.

use std::collections::BTreeSet;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use chrono::{DateTime, Duration, FixedOffset};
use serde_norway::Value;
use sha1::{Digest, Sha1};
use unicode_normalization::UnicodeNormalization;

use crate::config::Config;
use crate::markdown::existing::parse_existing;
use crate::markdown::render::{render_meeting_with_status, transcript_disposition, Disposition, RenderError, Status};
use crate::model::{Meeting, SourceName};
use crate::paths::{meeting_relpath, MAX_FILENAME};
use crate::state::{IndexEntry, State};

/// A file edited this recently (and not by us) is assumed to be open in an editor.
const LIVE_EDIT_WINDOW_SECS: i64 = 600;
/// Whatever the sources say, a meeting is final this long after it ended.
pub const FORCE_FINAL_DAYS: i64 = 14;

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error("{key}: {source}")]
    Io { key: String, source: std::io::Error },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    Written { path: String, moved: bool },
    Unchanged,
    SkippedFinal,
    SkippedLiveEdit,
}

/// `Final` once `finalize_after_hours` have passed and every source answered
/// (`complete`), or unconditionally after 14 days.
pub fn effective_status(end: DateTime<FixedOffset>, cfg: &Config, now: DateTime<FixedOffset>, complete: bool) -> Status {
    let age = now - end;
    if age >= Duration::days(FORCE_FINAL_DAYS) || (complete && age >= Duration::hours(cfg.finalize_after_hours as i64)) {
        Status::Final
    } else {
        Status::Open
    }
}

/// Drop the `updated:` line from the leading front matter block only.
pub fn strip_updated(text: &str) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let bare = |l: &str| l.trim_end_matches(['\r', '\n']).to_string();
    if lines.first().map(|l| bare(l)) != Some("---".to_string()) {
        return text.to_string();
    }
    let Some(close) = (1..lines.len()).find(|i| bare(lines[*i]) == "---") else {
        return text.to_string();
    };
    let mut out = String::new();
    out.push_str(lines[0]);
    for l in &lines[1..close] {
        if !l.starts_with("updated:") {
            out.push_str(l);
        }
    }
    out.push_str(&lines[close..].concat());
    out
}

/// Insert ` (<first 6 hex of sha1(key)>)` before the extension, within the filename limit.
pub fn disambiguate(rel: &str, key: &str) -> String {
    let digest = Sha1::digest(key.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let suffix = format!(" ({})", &hex[..6]);
    let (dir, file) = rel.rsplit_once('/').map_or(("", rel), |(d, f)| (d, f));
    let stem = file.strip_suffix(".md").unwrap_or(file);
    let keep = MAX_FILENAME - ".md".len() - suffix.chars().count();
    let cut: String = stem.chars().take(keep).collect();
    let cut = cut.trim_end_matches([' ', '-', '.']);
    let stem = if cut.is_empty() { "Untitled" } else { cut };
    if dir.is_empty() {
        format!("{stem}{suffix}.md")
    } else {
        format!("{dir}/{stem}{suffix}.md")
    }
}

/// Lexically normalise a relative path: drop `.` components and empty segments.
fn lexical(rel: &str) -> String {
    rel.split('/').filter(|c| !c.is_empty() && *c != ".").collect::<Vec<_>>().join("/")
}

fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut name = path.file_name().expect("file name").to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let result = std::fs::write(&tmp, content.as_bytes()).and_then(|_| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Remove `start` and its parents while they are empty, never `stop` or above.
fn prune_empty_dirs(start: &Path, stop: &Path) {
    let mut d = start.to_path_buf();
    while d != stop && d.starts_with(stop) {
        if std::fs::remove_dir(&d).is_err() {
            return;
        }
        match d.parent() {
            Some(p) => d = p.to_path_buf(),
            None => return,
        }
    }
}

fn mtime_secs(path: &Path) -> Option<i64> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(match m.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    })
}

/// Lines of the leading front matter block, if the file has one.
fn front_matter_text(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut lines = std::io::BufReader::new(file).lines();
    if lines.next()?.ok()?.trim_end() != "---" {
        return None;
    }
    let mut out = String::new();
    for line in lines {
        let line = line.ok()?;
        if line.trim_end() == "---" {
            return Some(out);
        }
        out.push_str(&line);
        out.push('\n');
    }
    None
}

fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            markdown_files(&p, out);
        } else if ft.is_file() && p.extension().is_some_and(|x| x == "md") {
            out.push(p);
        }
    }
}

/// Normalised comparison key for paths: NFC and lowercase, so spellings that a
/// case- or normalization-insensitive filesystem treats as one file compare equal.
fn path_key(p: &str) -> String {
    p.nfc().collect::<String>().to_lowercase()
}

/// What identifies a meeting's file: its source links, and its source IDs (as a path or
/// query segment of a recorded link), for files whose links are not known this run.
#[derive(Debug, Clone, Default)]
pub struct Identity {
    pub links: BTreeSet<String>,
    pub ids: BTreeSet<String>,
}

impl Identity {
    pub fn of(m: &Meeting, prior: Option<&IndexEntry>) -> Identity {
        let mut ids: BTreeSet<String> = m.source_ids.values().cloned().collect();
        if let Some(e) = prior {
            ids.extend(e.source_ids.values().cloned());
        }
        Identity { links: m.source_links.values().flatten().cloned().collect(), ids }
    }

    fn matches_link(&self, link: &str) -> bool {
        self.links.contains(link)
            || link.split(['/', '?', '#', '=', '&']).any(|seg| !seg.is_empty() && self.ids.contains(seg))
    }
}

/// Does the file's front matter identify it as this meeting's file?
fn identity_matches(path: &Path, key: &str, ident: &Identity) -> bool {
    let Some(text) = front_matter_text(path) else { return false };
    let Ok(Value::Mapping(front)) = serde_norway::from_str::<Value>(&text) else { return false };
    if front.get("calendar_event_id").and_then(Value::as_str) == Some(key) {
        return true;
    }
    match front.get("source_links") {
        Some(Value::Mapping(m)) => m.values().filter_map(Value::as_str).any(|l| ident.matches_link(l)),
        _ => false,
    }
}

/// Find a moved or renamed file for a meeting by its front matter identity.
fn find_renamed(notes_dir: &Path, key: &str, ident: &Identity, owned_elsewhere: &BTreeSet<String>) -> Option<PathBuf> {
    let mut files = Vec::new();
    markdown_files(notes_dir, &mut files);
    files
        .into_iter()
        .filter(|p| !owned_elsewhere.contains(&path_key(&p.to_string_lossy())))
        .find(|p| identity_matches(p, key, ident))
}

fn owned_elsewhere(root: &Path, state: &State, key: &str) -> BTreeSet<String> {
    state
        .index
        .iter()
        .filter(|(k, _)| k.as_str() != key)
        .map(|(_, e)| root.join(&e.path))
        .filter_map(|p| p.canonicalize().ok())
        .map(|p| path_key(&p.to_string_lossy()))
        .collect()
}

/// The file an indexed meeting already has: its index path when that is a file inside the
/// notes folder, else a file found by identity (the owner moved or renamed it). `None` for a key
/// that is not in the index. The sync reads this file before rendering, to keep sections.
pub fn locate_existing(root: &Path, cfg: &Config, state: &State, key: &str, ident: &Identity) -> Option<PathBuf> {
    let entry = state.index.get(key)?;
    let root = root.canonicalize().ok()?;
    let base = root.join(&cfg.notes_folder).canonicalize().ok()?;
    match root.join(&entry.path).canonicalize() {
        Ok(p) if p.starts_with(&base) && p.is_file() => Some(p),
        Ok(p) if !p.starts_with(&base) => None,
        _ => find_renamed(&base, key, ident, &owned_elsewhere(&root, state, key)),
    }
}

/// Are these two paths the same file (hard link, or one file under two spellings
/// on a case- or normalization-insensitive filesystem)?
fn same_file(a: &Path, b: &Path) -> bool {
    // Device and inode on Unix; volume serial number and file index on Windows, so a hard-link
    // pair is recognised there too (comparing canonical paths would miss it).
    same_file::is_same_file(a, b).unwrap_or(false)
}

fn transcript_fields(m: &Meeting, prior: Option<&IndexEntry>) -> (Option<usize>, Option<SourceName>) {
    if m.keep_transcript {
        return prior.map_or((None, None), |e| (e.transcript_chars, e.transcript_source));
    }
    match &m.transcript {
        Some(t) if transcript_disposition(Some(t)) == Disposition::Verbatim => {
            (t.expected_chars.or_else(|| t.text.as_ref().map(|s| s.chars().count())), Some(t.source))
        }
        _ => (None, None),
    }
}

/// Edited within the live-edit window, and not by us (its mtime is not the one we recorded)?
fn is_live_edit(path: &Path, entry: Option<&IndexEntry>, now: DateTime<FixedOffset>) -> bool {
    match mtime_secs(path) {
        Some(mt) => entry.and_then(|e| e.written_mtime) != Some(mt) && (now.timestamp() - mt).abs() <= LIVE_EDIT_WINDOW_SECS,
        None => false,
    }
}

/// The skips `write_meeting` would make for this existing file (final, or live-edited), checked
/// before any work such as extraction is spent on the meeting.
pub fn precheck(path: &Path, existing_status: &str, entry: Option<&IndexEntry>, now: DateTime<FixedOffset>) -> Option<WriteOutcome> {
    if existing_status == "final" {
        Some(WriteOutcome::SkippedFinal)
    } else if is_live_edit(path, entry, now) {
        Some(WriteOutcome::SkippedLiveEdit)
    } else {
        None
    }
}

/// Render `m` into the notes repo at `root` and update `state.index`.
///
/// Render errors come back as `Err` and leave both the existing file and the
/// state untouched. `complete` says every source answered and extraction succeeded.
pub fn write_meeting(
    root: &Path,
    cfg: &Config,
    state: &mut State,
    m: &Meeting,
    complete: bool,
    now: DateTime<FixedOffset>,
) -> Result<WriteOutcome, WriteError> {
    let key = m.key.as_str();
    let io_err = |source| WriteError::Io { key: key.to_string(), source };
    let root = root.canonicalize().map_err(io_err)?;
    let notes_dir = root.join(&cfg.notes_folder);

    // Which relative path does the meeting want, and does another meeting own it?
    let mut new_rel = meeting_relpath(&cfg.notes_folder, m.start, &m.title, cfg.timezone);
    let owner = state
        .index
        .iter()
        .find(|(_, e)| path_key(&lexical(&e.path)) == path_key(&new_rel))
        .map(|(k, _)| k.as_str());
    if owner.is_some_and(|k| k != key) {
        new_rel = disambiguate(&new_rel, key);
    }
    let new_path = root.join(&new_rel);

    // Find the file this meeting already has, if any.
    let entry = state.index.get(key).cloned();
    let ident = Identity::of(m, entry.as_ref());
    let mut existing_path: Option<PathBuf> = None;
    if let Some(e) = &entry {
        let resolved = notes_dir.canonicalize().ok().and_then(|base| {
            let cand = root.join(&e.path).canonicalize().ok()?;
            if cand.starts_with(&base) {
                Some(Ok(cand))
            } else {
                Some(Err(()))
            }
        });
        match resolved {
            Some(Ok(cand)) if cand.is_file() => existing_path = Some(cand),
            Some(Err(())) => eprintln!("{key}: index path is outside the notes folder; ignored"),
            _ => {
                let elsewhere = owned_elsewhere(&root, state, key);
                let base = notes_dir.canonicalize().unwrap_or(notes_dir.clone());
                match find_renamed(&base, key, &ident, &elsewhere) {
                    Some(p) => existing_path = Some(p),
                    None => eprintln!("recreating {key}"),
                }
            }
        }
    }
    let mut new_path = new_path;
    // A file already at our path is only adopted by its key or links, as before: source IDs
    // identify a moved file of an indexed meeting (the rename scan above), not a stranger's.
    let ident = Identity { links: ident.links, ids: BTreeSet::new() };
    if existing_path.is_none() && new_path.is_file() {
        if identity_matches(&new_path, key, &ident) {
            existing_path = Some(new_path.canonicalize().map_err(io_err)?);
        } else {
            // Someone else's file (or a hand-made one) sits on our path: take the suffixed name.
            new_rel = disambiguate(&new_rel, key);
            new_path = root.join(&new_rel);
            if new_path.is_file() {
                if identity_matches(&new_path, key, &ident) {
                    existing_path = Some(new_path.canonicalize().map_err(io_err)?);
                } else {
                    return Err(io_err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!("{new_rel} exists and belongs to another meeting"),
                    )));
                }
            }
        }
    }

    let existing_text = match &existing_path {
        Some(p) => Some(
            String::from_utf8(std::fs::read(p).map_err(io_err)?)
                .map_err(|e| io_err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: {e}", p.display()))))?,
        ),
        None => None,
    };
    let existing = existing_text.as_deref().map(parse_existing);
    if existing.as_ref().is_some_and(|e| e.status == "final") {
        return Ok(WriteOutcome::SkippedFinal);
    }

    // A recent edit we did not make: leave the file alone.
    if let Some(p) = &existing_path {
        if is_live_edit(p, entry.as_ref(), now) {
            return Ok(WriteOutcome::SkippedLiveEdit);
        }
    }

    let status = effective_status(m.end, cfg, now, complete);
    let content = render_meeting_with_status(m, cfg, now, existing.as_ref(), status)?;

    let target_canon = new_path.parent().and_then(|p| p.canonicalize().ok()).map(|p| p.join(new_path.file_name().unwrap()));
    // Two spellings of one file (case or Unicode form) are a rename in place, not a move.
    let same = existing_path.as_deref().is_some_and(|old| same_file(old, &new_path));
    let moved = match (&existing_path, &target_canon) {
        _ if same => false,
        (Some(old), Some(new)) => old != new,
        (Some(old), None) => old != &new_path,
        _ => false,
    };
    let prior_mtime = entry.as_ref().and_then(|e| e.written_mtime);
    let mut written_mtime = prior_mtime;
    let outcome = if existing_text.is_some() && !moved && strip_updated(&content) == strip_updated(existing_text.as_deref().unwrap()) {
        WriteOutcome::Unchanged
    } else {
        if let Some(old) = existing_path.as_deref().filter(|_| same) {
            // Only a spelling difference (case / Unicode form) is renamed in place, and
            // before the write so the new content lands in the renamed file. A genuine
            // hard-link pair is left alone: the write gives new_path its own inode.
            if path_key(&old.to_string_lossy()) == path_key(&new_path.to_string_lossy()) && old != new_path {
                std::fs::rename(old, &new_path).map_err(io_err)?;
            }
        }
        write_atomic(&new_path, &content).map_err(io_err)?;
        written_mtime = mtime_secs(&new_path);
        if moved {
            let old = existing_path.as_ref().expect("moved implies an existing file");
            std::fs::remove_file(old).map_err(io_err)?;
            if let Some(parent) = old.parent() {
                prune_empty_dirs(parent, &notes_dir.canonicalize().unwrap_or(notes_dir.clone()));
            }
        }
        WriteOutcome::Written { path: new_rel.clone(), moved }
    };

    let (transcript_chars, transcript_source) = transcript_fields(m, entry.as_ref());
    state.index.insert(
        key.to_string(),
        IndexEntry {
            path: new_rel,
            status: status.as_str().to_string(),
            end: m.end,
            source_ids: m.source_ids.clone(),
            transcript_chars,
            transcript_source,
            extraction_hash: entry.as_ref().and_then(|e| e.extraction_hash.clone()),
            written_mtime,
            complete,
            notes_hashes: entry.as_ref().map(|e| e.notes_hashes.clone()).unwrap_or_default(),
        },
    );
    Ok(outcome)
}
