//! File logging: daily-rotated files, at most 14 kept, only counts, keys, source names and
//! content-free errors.

use std::path::{Path, PathBuf};

use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};
use tracing_appender::rolling::{RollingFileAppender, Rotation};

pub const MAX_FILES: usize = 14;

/// `~/Library/Logs/vaire` on macOS; the platform's local data directory elsewhere.
pub fn log_dir_for(macos: bool, home: Option<&Path>, data_local: Option<&Path>) -> Option<PathBuf> {
    if macos {
        Some(home?.join("Library/Logs/vaire"))
    } else {
        Some(data_local?.join("vaire/logs"))
    }
}

/// `VAIRE_LOG_DIR` overrides the location (tests use it to stay out of the real log folder).
pub fn log_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("VAIRE_LOG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d));
    }
    log_dir_for(cfg!(target_os = "macos"), dirs::home_dir().as_deref(), dirs::data_local_dir().as_deref())
}

pub fn writer_in(dir: &Path) -> std::io::Result<(NonBlocking, WorkerGuard)> {
    std::fs::create_dir_all(dir)?;
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("vaire")
        .filename_suffix("log")
        .max_log_files(MAX_FILES)
        .build(dir)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(tracing_appender::non_blocking(appender))
}

/// Events from the `vaire` crate only: a dependency (rmcp, reqwest, hyper) can log URLs or
/// payloads, so its events never reach the file.
pub fn subscriber(writer: NonBlocking) -> impl tracing::Subscriber + Send + Sync {
    use tracing_subscriber::{filter::Targets, layer::SubscriberExt, Layer};
    let only_vaire = Targets::new().with_target("vaire", tracing::Level::INFO);
    tracing_subscriber::registry().with(tracing_subscriber::fmt::layer().with_writer(writer).with_ansi(false).with_filter(only_vaire))
}

/// Installs the global subscriber. Failure to log never stops a run; the guard must be kept
/// alive until the end of `main` so buffered lines are flushed.
pub fn init() -> Option<WorkerGuard> {
    let dir = log_dir()?;
    let (writer, guard) = match writer_in(&dir) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("warning: logging disabled ({:?})", e.kind());
            return None;
        }
    };
    tracing::subscriber::set_global_default(subscriber(writer)).ok()?;
    Some(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_dirs() {
        assert_eq!(
            log_dir_for(true, Some(Path::new("/Users/k")), Some(Path::new("/x"))),
            Some(PathBuf::from("/Users/k/Library/Logs/vaire"))
        );
        assert_eq!(
            log_dir_for(false, Some(Path::new("/home/k")), Some(Path::new("/home/k/.local/share"))),
            Some(PathBuf::from("/home/k/.local/share/vaire/logs"))
        );
        assert_eq!(log_dir_for(true, None, Some(Path::new("/x"))), None);
        assert_eq!(log_dir_for(false, None, None), None);
    }

    #[test]
    fn writes_a_daily_file_and_keeps_at_most_14() {
        let d = tempfile::tempdir().unwrap();
        for day in 1..=20 {
            std::fs::write(d.path().join(format!("vaire.2026-10-{day:02}.log")), "old\n").unwrap();
        }
        let (w, guard) = writer_in(d.path()).unwrap();
        let sub = subscriber(w);
        tracing::subscriber::with_default(sub, || {
            tracing::info!(written = 3, "sync finished");
            tracing::info!(target: "vaire::sync", "from a vaire module");
            tracing::info!(target: "hyper::client", uri = "https://secret.example/x", "dependency chatter");
            tracing::error!(target: "rmcp::transport", payload = "MEETING TEXT", "dependency error");
        });
        drop(guard);
        let names: Vec<String> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.len() <= MAX_FILES, "{names:?}");
        let today = names.iter().find(|n| !n.starts_with("vaire.2026-10")).expect("today's file");
        let text = std::fs::read_to_string(d.path().join(today)).unwrap();
        assert!(text.contains("sync finished") && text.contains("written=3"), "{text}");
        assert!(text.contains("from a vaire module"), "{text}");
        assert!(!text.contains("secret.example") && !text.contains("MEETING TEXT") && !text.contains("dependency"), "{text}");
    }
}
