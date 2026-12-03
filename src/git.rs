//! The notes repo's git steps, through the `git` CLI in the notes root.
//!
//! The app never changes git config or the author, and stages only the paths it owns. Errors
//! carry no git output: file names in it are meeting titles.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub struct Git {
    root: PathBuf,
    program: std::ffi::OsString,
}

pub const BUSY: &str = "git: repository busy (a rebase, merge, cherry-pick or revert is in progress, or paths are unmerged); git skipped";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullOutcome {
    Ok,
    /// The pull failed (for example offline); committing locally is still safe.
    Failed(String),
    /// The repo is busy or the pull left something to resolve: no staging, commit or push.
    Blocked(String),
}

/// Outcome of the commit-and-push step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Published {
    /// The commit made this run, as it ended up on the branch (after any rebase).
    pub commit: Option<String>,
    pub pushed: bool,
    pub errors: Vec<String>,
}

/// What the notes root is, as far as git goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoKind {
    /// No repository, or a folder inside one (a subfolder of some outer repo is not ours).
    NotRepo,
    /// The root of a repository with no remote: commit only.
    NoRemote,
    /// The root of a repository with at least one remote.
    Remote,
}

impl Git {
    pub fn new(root: &Path) -> Git {
        Git {
            root: root.to_path_buf(),
            program: "git".into(),
        }
    }

    fn run(&self, args: &[&str]) -> std::io::Result<Output> {
        Command::new(&self.program)
            .args(args)
            .current_dir(&self.root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()
    }

    /// Runs git; `Err` is a content-free description.
    fn ok(&self, what: &str, args: &[&str]) -> Result<String, String> {
        match self.run(args) {
            Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
            Ok(o) => Err(format!("git {what} failed ({})", o.status.code().map_or("signal".into(), |c| format!("exit {c}")))),
            Err(e) => Err(format!("git {what} could not run: {:?}", e.kind())),
        }
    }

    fn git_path_exists(&self, name: &str) -> bool {
        self.ok("rev-parse", &["rev-parse", "--git-path", name]).is_ok_and(|p| self.root.join(p).exists())
    }

    fn rebase_in_progress(&self) -> bool {
        ["rebase-merge", "rebase-apply"].iter().any(|d| self.git_path_exists(d))
    }

    fn unmerged(&self) -> bool {
        self.ok("diff", &["diff", "--name-only", "--diff-filter=U"]).map_or(true, |o| !o.is_empty())
    }

    fn stash_count(&self) -> usize {
        self.ok("stash list", &["stash", "list"]).map_or(0, |o| o.lines().filter(|l| !l.is_empty()).count())
    }

    /// Is the notes root inside a git work tree?
    pub fn is_repo(&self) -> bool {
        self.ok("rev-parse", &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|o| o == "true")
    }

    /// The notes root is a repository only when it is that repository's top level; a folder nested
    /// in an unrelated repo is `NotRepo`. Paths are compared canonicalized, never as strings.
    /// If git can't tell (it won't spawn, or rev-parse fails for a reason other than "not a
    /// repository", such as a git missing from the scheduler's PATH), a `.git` in the root means
    /// `Remote`, so the run takes the full git path and reports git's errors instead of silently
    /// dropping versioning. Without a `.git` it is `NotRepo`.
    pub fn kind(&self) -> RepoKind {
        let unknown = || {
            if self.root.join(".git").exists() {
                RepoKind::Remote
            } else {
                RepoKind::NotRepo
            }
        };
        let out = Command::new(&self.program)
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(&self.root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output();
        let Ok(out) = out else { return unknown() };
        if !out.status.success() {
            // A `.git` that git cannot use (such as a file naming a missing gitdir) is a damaged
            // repository, not a plain folder: take the full git path and report git's errors.
            if self.root.join(".git").exists() {
                return RepoKind::Remote;
            }
            let err = String::from_utf8_lossy(&out.stderr);
            return if err.contains("not a git repository") || err.contains("work tree") {
                RepoKind::NotRepo
            } else {
                unknown()
            };
        }
        let top = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let (Ok(top), Ok(root)) = (
            std::fs::canonicalize(top),
            std::fs::canonicalize(&self.root),
        ) else {
            return unknown();
        };
        if top != root {
            RepoKind::NotRepo
        } else if self.has_remote() {
            RepoKind::Remote
        } else {
            RepoKind::NoRemote
        }
    }

    /// The top folder of a repository that contains the root without being the root itself
    /// (`kind()` is `NotRepo` then). Used by `doctor` to tell this apart from a plain folder.
    pub fn enclosing_toplevel(&self) -> Option<PathBuf> {
        let out = Command::new(&self.program)
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(&self.root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let top = std::fs::canonicalize(String::from_utf8_lossy(&out.stdout).trim()).ok()?;
        let root = std::fs::canonicalize(&self.root).ok()?;
        (top != root).then_some(top)
    }

    pub fn has_remote(&self) -> bool {
        self.ok("remote", &["remote"]).is_ok_and(|o| !o.is_empty())
    }

    /// A stash entry that git's own `--autostash` left behind (its re-apply failed).
    pub fn autostash_left(&self) -> bool {
        self.ok("stash list", &["stash", "list", "--format=%gs"])
            .is_ok_and(|o| o.lines().any(|s| s == "autostash" || s.ends_with(": autostash")))
    }

    /// A rebase, merge, cherry-pick or revert in progress, or unmerged paths: someone (the owner)
    /// is in the middle of something. The app then does no git at all.
    pub fn busy(&self) -> bool {
        ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"].iter().any(|f| self.git_path_exists(f))
            || self.rebase_in_progress()
            || self.unmerged()
    }

    /// Our own `pull --rebase --autostash`, then a check of what it left. Only called when the
    /// repo was not busy, so a rebase in progress afterwards is the one we started.
    fn pull_rebase(&self, stage: &str) -> PullOutcome {
        let stashes = self.stash_count();
        let r = self.ok("pull", &["pull", "--rebase", "--autostash", "--quiet"]);
        if self.rebase_in_progress() {
            return match self.ok("rebase --abort", &["rebase", "--abort"]) {
                Ok(_) => PullOutcome::Blocked(format!("git {stage} hit a rebase conflict; rebase aborted, commits left local")),
                Err(_) => PullOutcome::Blocked(format!("git {stage} hit a rebase conflict and `git rebase --abort` failed; resolve by hand")),
            };
        }
        if self.unmerged() || self.stash_count() > stashes {
            return PullOutcome::Blocked(format!(
                "git {stage}: the autostash could not be re-applied; local changes are in `git stash`, resolve and `git stash drop`; nothing committed"
            ));
        }
        match r {
            Ok(_) => PullOutcome::Ok,
            Err(e) => PullOutcome::Failed(e),
        }
    }

    /// `pull --rebase --autostash` before work. `Blocked` means: do not stage, commit or push.
    pub fn pull(&self) -> PullOutcome {
        if self.busy() {
            return PullOutcome::Blocked(BUSY.into());
        }
        self.pull_rebase("pull")
    }

    /// Stages the owned paths that exist and commits them, only when they have staged changes.
    /// Other staged or unstaged work in the repo is left out of the commit.
    pub fn commit_owned(&self, owned: &[&str], message: &str) -> Result<Option<String>, String> {
        let paths: Vec<&str> = owned.iter().copied().filter(|p| self.root.join(p).exists() || self.tracked(p)).collect();
        if paths.is_empty() {
            return Ok(None);
        }
        let mut add = vec!["add", "--"];
        add.extend(&paths);
        self.ok("add", &add)?;
        // An empty directory adds nothing, and a commit pathspec must name known files.
        let paths: Vec<&str> = paths.into_iter().filter(|p| self.tracked(p)).collect();
        if paths.is_empty() {
            return Ok(None);
        }
        let mut diff = vec!["diff", "--cached", "--quiet", "--"];
        diff.extend(&paths);
        match self.run(&diff) {
            Ok(o) if o.status.success() => return Ok(None),
            Ok(o) if o.status.code() == Some(1) => {}
            _ => return Err("git diff failed".into()),
        }
        let mut commit = vec!["commit", "--quiet", "-m", message, "--"];
        commit.extend(&paths);
        self.ok("commit", &commit)?;
        self.ok("rev-parse", &["rev-parse", "HEAD"]).map(Some)
    }

    /// In the index or in HEAD (a path whose files were all deleted is only in HEAD).
    fn tracked(&self, path: &str) -> bool {
        self.ok("ls-files", &["ls-files", "--", path]).is_ok_and(|o| !o.is_empty())
            || self.ok("ls-tree", &["ls-tree", "-r", "--name-only", "HEAD", "--", path]).is_ok_and(|o| !o.is_empty())
    }

    /// Commits not yet on the upstream; `Err` when there is no upstream.
    fn ahead(&self) -> Result<u64, String> {
        let n = self.ok("rev-list", &["rev-list", "--count", "@{upstream}..HEAD"])
            .map_err(|_| "git: the notes branch has no upstream to push to".to_string())?;
        n.parse().map_err(|_| "git rev-list gave no count".into())
    }

    /// Pushes when there is anything to push. On a rejection: `pull --rebase` and push once
    /// more. A rebase conflict (ours) is aborted, the commits stay local, and it is reported.
    pub fn push(&self) -> Result<bool, String> {
        if self.ahead()? == 0 {
            return Ok(false);
        }
        if self.ok("push", &["push", "--quiet"]).is_ok() {
            return Ok(true);
        }
        match self.pull_rebase("pull before the push retry") {
            PullOutcome::Ok => {}
            PullOutcome::Failed(_) => return Err("git push rejected and the pull before the retry failed".into()),
            PullOutcome::Blocked(e) => return Err(e),
        }
        self.ok("push", &["push", "--quiet"]).map(|_| true).map_err(|_| "git push rejected twice".into())
    }

    /// Commit the owned paths, then push (unless `push` is false). Every failure is reported,
    /// none is fatal.
    pub fn publish(&self, owned: &[&str], message: &str, push: bool) -> Published {
        let mut out = Published::default();
        // Never stage over a conflict or into someone's operation.
        if self.busy() {
            out.errors.push(BUSY.into());
            return out;
        }
        match self.commit_owned(owned, message) {
            Ok(c) => out.commit = c,
            Err(e) => out.errors.push(e),
        }
        if push {
            match self.push() {
                Ok(p) => out.pushed = p,
                Err(e) => out.errors.push(e),
            }
        }
        if out.commit.is_some() {
            // A retry's rebase rewrites our commit; report the one on the branch.
            if let Ok(head) = self.ok("rev-parse", &["rev-parse", "HEAD"]) {
                out.commit = Some(head);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(dir: &Path, args: &[&str]) {
        let o = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    #[test]
    fn kind_of_plain_folder_nested_repo_no_remote_and_remote() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(Git::new(&plain).kind(), RepoKind::NotRepo);

        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        g(&repo, &["init", "-q"]);
        g(&repo, &["config", "user.name", "Rodion"]);
        g(&repo, &["config", "user.email", "rodion@example.com"]);
        let nested = repo.join("notes");
        std::fs::create_dir(&nested).unwrap();
        assert_eq!(Git::new(&nested).kind(), RepoKind::NotRepo);

        assert_eq!(Git::new(&repo).kind(), RepoKind::NoRemote);
        g(
            &repo,
            &["remote", "add", "origin", "https://example.com/notes.git"],
        );
        assert_eq!(Git::new(&repo).kind(), RepoKind::Remote);

        // A missing folder is not a repository either.
        assert_eq!(
            Git::new(&tmp.path().join("missing")).kind(),
            RepoKind::NotRepo
        );
    }

    #[test]
    fn dangling_git_file_is_not_a_plain_folder() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".git"), "gitdir: /nonexistent\n").unwrap();
        assert_eq!(Git::new(tmp.path()).kind(), RepoKind::Remote);
    }

    #[test]
    fn enclosing_toplevel_only_for_a_folder_inside_another_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(Git::new(&plain).enclosing_toplevel(), None);
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        g(&repo, &["init", "-q"]);
        let nested = repo.join("notes");
        std::fs::create_dir(&nested).unwrap();
        assert_eq!(Git::new(&nested).enclosing_toplevel(), Some(std::fs::canonicalize(&repo).unwrap()));
        assert_eq!(Git::new(&repo).enclosing_toplevel(), None);
    }

    #[test]
    fn kind_falls_back_to_the_full_git_path_when_git_cannot_run() {
        let tmp = tempfile::tempdir().unwrap();
        let mut git = Git::new(tmp.path());
        git.program = "vaire-no-such-git-program".into();
        assert_eq!(git.kind(), RepoKind::NotRepo, "no .git, nothing to version");
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        assert_eq!(
            git.kind(),
            RepoKind::Remote,
            "a .git means the run reports git's own errors"
        );
    }
}
