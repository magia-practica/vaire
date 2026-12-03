# Optional git and API-key extraction Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let Vairë run with a plain notes folder, with an Anthropic API key instead of the `claude` CLI or with extraction off, and document building it on Windows and Linux.

**Architecture:**
- A new `extraction.mode` picks one of three things: the existing `ClaudeCli` extractor, a new `AnthropicApi` extractor (raw HTTPS to the Messages API, key from the OS credential store), or no extraction.
- `sync` works out each run what the notes folder is (not a repo, a repo without a remote, a repo with a remote) and runs only the git steps that fit.
- `doctor` and the README follow.

**Tech Stack:** Rust 2021, tokio, reqwest 0.13 (rustls), keyring 4, serde_json, toml. New: `rpassword` for no-echo key entry.

**Spec:** `docs/superpowers/specs/2026-12-03-optional-git-and-api-extraction-design.md`

## Global Constraints

- **The repo is public.** Fixtures use fictional Dostoyevsky names and `example.com` addresses. Test keys are obviously fake: `sk-ant-test-0000`.
- **The API key never appears** in `config.toml`, logs, errors, notes, the run report, `Debug` output or process arguments.
- **Meeting content never appears** in logs or errors. Log counts, IDs and errors only.
- **`ANTHROPIC_API_KEY` from the environment is never read.**
- **No behaviour or output change** for `mode = "claude"` with a git repo that has a remote. Existing test expectations and golden files stay as they are. Construction sites may gain new `Deps` fields.
- **Config values:**
  - `extraction.mode` is `"claude"` (default when missing), `"api"` or `"off"`. Any other value is a config error naming `extraction.mode`.
  - `model` default `claude-sonnet-5-5`.
- **Credential store:** service `vaire`, key `anthropic`.
- **API:** `POST https://api.anthropic.com/v1/messages`, headers `x-api-key`, `anthropic-version: 2023-06-01`, `content-type: application/json`.
- **API retries:**
  - A 400, 401 or 403 is not retried. Everything else is retried once, including 429, 529, 5xx, timeouts, network errors and `Invalid`.
  - The wait before the retry is `retry-after` when present (capped at 60 s), otherwise 10 s.
  - The 180 s timeout applies to each attempt.
- **"Is a repository"** means `git rev-parse --show-toplevel` equals the canonicalized `notes_repo_path`.
- **Cross-platform:** `cargo test` passes on macOS, Windows and Linux CI.
- **Running tests:** use `env -u ANTHROPIC_API_KEY cargo test` locally (see CLAUDE.md).
- **Commits** end with the attribution lines from the session (Co-Authored-By / Claude-Session).

## Review Focus

1. **A pasted key with a trailing newline or spaces** is trimmed before the shape check and storing, not rejected. *(Task 2)*
2. **A notes folder nested inside an unrelated repo**, such as a home-folder or dotfiles repo, is a plain folder. Nothing is pulled, committed or pushed in the outer repo. *(Task 5)*
3. **Switching to `off` and back to `api`/`claude` with unchanged notes** keeps the existing sections and ticked checkboxes. *(Task 4)*
4. **An API reply whose text is wrapped in a ```json fence** parses the same as the CLI path. *(Task 3)*
5. **The credential store is unavailable**, for example on headless Linux with no Secret Service. Both `doctor` and `sync` report a content-free error and never panic. *(Tasks 4 and 6)*

---

### Task 0: Start from current main

PR #1 (`owner-name-and-bundle-id`) touches README, config and init. If it has merged, bring it in with `git merge origin/main`, never a rebase. If it hasn't merged, carry on from this branch. Conflicts in README/init then get resolved at merge time.

- [ ] **Step 1:** `git fetch origin && gh pr view 1 -R magia-practica/vaire --json state -q .state`. If `MERGED`, run `git merge --no-edit origin/main` and then `env -u ANTHROPIC_API_KEY cargo test`. Expected: all pass.

### Task 1: `extraction.mode` config, init template and `--version`

**Files:**
- Modify: `src/config.rs` (`ExtractionConfig`, `load_config`, tests)
- Modify: `src/init.rs` (template, tests)
- Modify: `src/main.rs` (`--version`, usage)
- Test: `tests/commands.rs`

**Interfaces:**
- Produces:
  - `pub enum ExtractionMode { Claude, Api, Off }` in `config.rs`, with `#[serde(rename_all = "lowercase")]`, `Default = Claude`.
  - `ExtractionConfig { mode: ExtractionMode, runner: String, model: String }`.
  - `ConfigError` gains a variant whose message contains `extraction.mode`.

- [ ] **Step 1: Write failing tests in `config.rs`:**
  - `mode_defaults_to_claude`: the existing valid text has no `mode`, so `cfg.extraction.mode == ExtractionMode::Claude`.
  - `mode_api_and_off_parse`: `[extraction]\nmode = "api"` gives `Api`, and the same for `"off"`.
  - `unknown_mode_is_an_error_naming_the_key`: `mode = "gpt"` makes `load_config(..).unwrap_err().to_string().contains("extraction.mode")`.
- [ ] **Step 2:** `env -u ANTHROPIC_API_KEY cargo test --lib config::` fails (no `mode`).
- [ ] **Step 3: Implement.** Deserialize `mode` as an `Option<String>` in `Raw` and map it, so an unknown value becomes the new `ConfigError` variant rather than a generic TOML error.
- [ ] **Step 4: Init template (`src/init.rs`).**
  - Change the `notes_repo_path` comment to: `# The folder for your notes. It can be a git repository, but doesn't have to be.`
  - Under `[extraction]`, add before `runner`:
    `# How action items, decisions and deadlines are extracted: "claude" (the Claude Code CLI), "api" (an Anthropic API key stored with `vaire auth anthropic`) or "off".` followed by `mode = "claude"`. Note that `runner` applies only to `"claude"`.
  - Set `[sources.claude_meetings] enabled = false` with the comment `# Needs the cloud exporter (cloud/claude-meetings.md) and a notes folder that is a git repository with a remote.`
  - Add test `template_disables_claude_meetings_and_documents_modes`: the template contains `mode = "claude"`, contains `[sources.claude_meetings]\nenabled = false`, and loads with `load_config` once the required keys are filled (reuse the existing fill helper).
- [ ] **Step 5: `--version`.** `vaire --version` (and `-V`) prints `vaire <CARGO_PKG_VERSION>` and exits 0. Add it to `USAGE`. Test in `tests/commands.rs`: `version_prints_the_crate_version` asserts stdout == `format!("vaire {}\n", env!("CARGO_PKG_VERSION"))`.
- [ ] **Step 6:** `env -u ANTHROPIC_API_KEY cargo test` passes.
- [ ] **Step 7:** Commit: `Config: extraction.mode; init template for plain folders; vaire --version`.

### Task 2: Storing the API key (`vaire auth anthropic`)

**Files:**
- Modify: `src/auth/store.rs` (add `delete`)
- Create: `src/auth/anthropic.rs`; Modify: `src/auth/mod.rs`
- Modify: `src/main.rs`, `Cargo.toml` (`rpassword`)

**Interfaces:**
- Produces:
  - `store::delete(key: &str) -> Result<bool>`: `true` when something was removed, `false` on `NoEntry`.
  - In `auth::anthropic`:
    - `pub const KEY: &str = "anthropic";`
    - `pub fn normalize_key(raw: &str) -> Result<String, KeyShapeError>`: trims surrounding whitespace, then requires non-empty, no internal whitespace, and the prefix `sk-ant-`. `KeyShapeError`'s `Display` never contains the input.
    - `pub fn store_key(raw: &str) -> anyhow::Result<()>` (normalizes, then stores)
    - `pub fn remove_key() -> anyhow::Result<bool>`
    - `pub fn get_key() -> anyhow::Result<Option<String>>`
    - `pub fn has_key() -> anyhow::Result<bool>`

- [ ] **Step 1: Write failing unit tests** for `normalize_key`:
  - `"  sk-ant-test-0000\n"` gives `Ok("sk-ant-test-0000")`.
  - `""` is an error.
  - `"sk-ant-te st"` is an error.
  - `"sk-proj-abc"` is an error.
  - `format!("{}", err)` does not contain `"te st"` or `"sk-proj"`.
- [ ] **Step 2:** Run and see them fail; implement; run and see them pass.
- [ ] **Step 3: CLI.**
  - `vaire auth anthropic` reads the key with `rpassword::prompt_password("Anthropic API key: ")` when stdin is a terminal. Otherwise it reads one line from stdin.
  - It calls `store_key` and prints exactly `stored`.
  - `vaire auth anthropic --remove` prints `removed`, or `no key stored`.
  - Errors print the content-free message and exit 1.
  - Add both to `USAGE`.
- [ ] **Step 4: Test in `tests/commands.rs`** (no real keychain involved): `auth_anthropic_rejects_a_bad_key_without_echoing_it`. Pipe `not-a-key-SECRET\n` to stdin. Expected: exit code 1, and neither stdout nor stderr contains `SECRET`.
- [ ] **Step 5:** `env -u ANTHROPIC_API_KEY cargo test` passes. Commit: `vaire auth anthropic: store the API key in the credential store`.

### Task 3: The `AnthropicApi` extractor

**Files:**
- Modify: `src/extract.rs` (split the parser, expose the prompt)
- Create: `src/extract_api.rs`; Modify: `src/lib.rs`
- Test: `tests/extract_api.rs` (local fake HTTP server on `127.0.0.1:0`, like `tests/gemini.rs`)

**Interfaces:**
- Consumes: `ExtractError`, `Extractor`, and `build_prompt` from `extract.rs` (make it `pub(crate)` or `pub`).
- Produces:
  - In `extract.rs`: `pub fn parse_model_text(text: &str, notes: &BTreeMap<SourceName, String>, cfg: &Config) -> Result<Extraction, ExtractError>`. This is everything in `parse_output` after the envelope is unwrapped, so `parse_output` calls it.
  - In `extract_api.rs`:
    - `pub const ENDPOINT: &str = "https://api.anthropic.com/v1/messages";`
    - `pub struct AnthropicApi`, with a hand-written `Debug` that prints `AnthropicApi { endpoint, key: "<redacted>" }`.
    - `AnthropicApi::new(key: String) -> Self`: the real endpoint, a 180 s timeout and a real sleep.
    - `AnthropicApi::with(endpoint: String, key: String, timeout: Duration, sleep: Arc<dyn Fn(Duration) + Send + Sync>) -> Self`: for tests.
    - `impl Extractor for AnthropicApi`.
- Request body: `{"model": cfg.extraction.model, "max_tokens": <builder's call, at least 4096>, "messages": [{"role": "user", "content": <build_prompt output>}]}`. The reply text is the concatenation of the `content[].text` blocks of type `text`. If `stop_reason` is `"max_tokens"`, the result is `Invalid`. Check the current Anthropic API docs before adding anything beyond this plain call.
- **Sync or async:** the trait stays sync. Use the reqwest `blocking` feature, or `tokio::runtime::Handle::current().block_on` inside the `spawn_blocking` thread. Builder's call, but tests must cover the path actually used.

- [ ] **Step 1: Write failing tests in `tests/extract_api.rs`.** The fake server records request headers and body, and answers from a per-test queue. A no-op `sleep` records the requested durations.
  - `sends_the_prompt_with_key_and_version_headers`: the request has `x-api-key: sk-ant-test-0000`, `anthropic-version: 2023-06-01`, and a body whose `model` is `claude-sonnet-5-5` and whose single user message contains `<notes source="granola">`. The reply is a valid extraction, and the result has one action item.
  - `fenced_json_reply_parses`: the same with the text wrapped in a ```json fence.
  - `retries_once_after_429_honouring_retry_after`: replies are 429 with `retry-after: 7`, then 200. Expected: `Ok`, and sleeps == `[7s]`.
  - `retry_after_is_capped_at_60s`: 429 with `retry-after: 600`, then 200. Expected: sleeps == `[60s]`.
  - `no_retry_on_401`: 401. Expected: `Err(Failed("http 401"))`, one request, no sleep.
  - `malformed_body_is_retried_then_invalid`: 200 `not json` twice. Expected: `Err(Invalid)`, two requests, sleeps == `[10s]`.
  - `timeout_is_per_attempt`: the server stalls, with a 200 ms timeout. Expected: `Err(Timeout)`, two attempts.
  - `error_and_debug_never_contain_key_or_body`: on a 500 whose body is `SECRET-BODY`, neither `format!("{e}")` nor `format!("{e:?}")` nor `format!("{api:?}")` contains `SECRET-BODY` or `sk-ant-test-0000`.
- [ ] **Step 2:** Run and see them fail. Split `parse_output`, implement `AnthropicApi`, and add `rpassword`/reqwest features as needed.
- [ ] **Step 3:** `env -u ANTHROPIC_API_KEY cargo test` passes, including the existing `tests/extract.rs` unchanged. Commit: `AnthropicApi extractor: call the Messages API directly`.

### Task 4: Wiring the modes into sync and render

**Files:**
- Modify: `src/sync.rs` (`Deps`, `deps_from_config`, `extract`, the run loop)
- Modify: `src/markdown/render.rs` (leave out the empty extraction sections in off mode)
- Modify: `src/markdown/existing.rs` only if `parse_lists` mishandles a file without the sections
- Test: `tests/sync.rs`, `tests/render.rs`

**Interfaces:**
- Consumes: `ExtractionMode` (Task 1), `auth::anthropic::get_key` (Task 2), `AnthropicApi::new` (Task 3).
- Produces: `Deps` gains:
  - `pub extraction: ExtractionMode`
  - `pub extraction_blocked: Option<String>`. When it is `Some`, no meeting is extracted, the message goes into `report.errors` once per run, and meetings count as not extracted.

**Behaviour:**
- `deps_from_config` picks the extractor:
  - `Claude` uses `ClaudeCli` as today.
  - `Api` with a stored key uses `AnthropicApi::new(key)`.
  - `Api` with no key sets `extraction_blocked = Some("extraction: no Anthropic API key stored; run `vaire auth anthropic`")`.
  - `Api` where `get_key` errors sets `extraction_blocked = Some("extraction: the credential store is unavailable")`.
  - `Off` keeps any extractor, which is never called.
- In `extract()`:
  - `Off` returns `(true, previous(), None)` without calling the extractor. The stored hash is left untouched.
  - `extraction_blocked` returns `(false, previous(), None)` with no per-meeting error.
- **Render:**
  - When `cfg.extraction.mode == Off`, each of `## Action items`, `## Decisions` and `## Deadlines` is left out if the list is empty **and** the existing file has no such heading.
  - Otherwise rendering is unchanged, including `_None recorded._`.

- [ ] **Step 1: Write failing tests:**
  - `tests/render.rs::off_mode_new_file_has_no_extraction_sections`: renders a meeting with empty lists, `mode = Off` and no existing file. The output has none of the three headings, and transcripts and notes are still present.
  - `tests/render.rs::off_mode_keeps_existing_sections_and_ticks`: the existing file has `## Action items` with `- [x] Send the draft to Sonya`. With `mode = Off` and lists from `parse_lists(existing)`, the output still contains `- [x] Send the draft to Sonya`.
  - `tests/sync.rs::off_mode_never_calls_the_extractor_and_finalizes`: a panicking fake extractor with `extraction = Off`. Expected: the run succeeds, and a meeting older than `finalize_after_hours` with complete sources is written final.
  - `tests/sync.rs::off_then_on_with_unchanged_notes_keeps_lists`: run 1 in `Claude` mode with a fake returning one item, run 2 in `Off`, run 3 in `Claude` with a counting fake. Expected: the item is still in the file after runs 2 and 3, and the run-3 extractor call count is 0.
  - `tests/sync.rs::blocked_extraction_reports_once_and_does_not_finalize`: `extraction_blocked = Some(..)` with two meetings. Expected: exactly one `report.errors` entry equal to the message, the extractor is never called, and no file is final.
- [ ] **Step 2:** Run and see them fail; implement; update the `Deps { .. }` literals in tests with `extraction: ExtractionMode::Claude, extraction_blocked: None`.
- [ ] **Step 3:** `env -u ANTHROPIC_API_KEY cargo test` passes, with golden files unchanged. Commit: `sync: extraction modes (claude, api, off)`.

### Task 5: Optional git

**Files:**
- Modify: `src/git.rs`, `src/sync.rs`
- Test: `tests/sync.rs`, `src/git.rs` tests

**Interfaces:**
- Produces:
  - `pub enum RepoKind { NotRepo, NoRemote, Remote }` and `Git::kind(&self) -> RepoKind` in `git.rs`. `NotRepo` covers no repo at all and a folder that isn't the top level.
  - `Git::publish(&self, owned: &[&str], message: &str, push: bool) -> Published`. With `push == false` it commits only; `pushed` is `false` and there are no push errors.
  - `Deps` gains `pub warnings: Vec<String>`, which `run` copies into `report.warnings`.

**Behaviour:**
- In `run`, when `deps.git` is true, work out `kind` once at the start:
  - `NotRepo` means no pull, commit or push.
  - `NoRemote` means commit only, with no pull.
  - `Remote` means today's path, byte for byte.
- A skipped pull leaves `pulled = true`, so it never sets `inbox_stale` or `degraded`.
- In `deps_from_config`, when `claude_meetings` is enabled and `Git::new(&cfg.notes_repo_path).kind() != Remote`, the source is not added. It is pushed to `not_installed` instead, and `warnings` gets `"claude_meetings: skipped; it needs a notes folder that is a git repository with a remote"`.

- [ ] **Step 1: Write failing tests:**
  - `git.rs::kind_of_plain_folder_nested_repo_no_remote_and_remote`: a temp plain dir gives `NotRepo`. A subfolder of a `git init` repo gives `NotRepo`. A repo root with no remote gives `NoRemote`. A repo root with `origin` gives `Remote`.
  - `tests/sync.rs::plain_folder_writes_files_without_git_or_errors`: the notes root is a plain temp dir. Expected: files are written, `report.errors` is empty, `degraded` is false and `commit` is `None`.
  - `tests/sync.rs::nested_folder_never_commits_into_the_outer_repo`: the outer `git init` repo has one commit and the notes root is `outer/notes`. After the run, `git -C outer rev-list --count HEAD` is still 1 and `git -C outer status --porcelain` shows the untracked notes.
  - `tests/sync.rs::repo_without_remote_commits_and_does_not_push_or_error`: `commit` is `Some`, `pushed` is false and `errors` is empty.
  - `tests/sync.rs::claude_meetings_in_plain_folder_is_a_warning_not_an_error`: built through the same path `deps_from_config` uses for that decision (extract a helper `claude_meetings_usable(root: &Path) -> bool` if needed). Expected: one `warnings` entry, no errors, not degraded.
- [ ] **Step 2:** Run and see them fail; implement; run the full suite. Existing remote-repo tests are unchanged.
- [ ] **Step 3:** Commit: `sync: git is optional (plain folder, local repo, repo with remote)`.

### Task 6: Doctor checks for extraction modes and folder kinds

**Files:**
- Modify: `src/doctor.rs` (`notes_repo_checks`, `run`, tests)

**Interfaces:**
- Consumes: `RepoKind` (Task 5), `auth::anthropic::has_key` (Task 2), `ExtractionMode` (Task 1).
- Produces:
  - `pub fn extraction_check(mode: ExtractionMode, has_key: anyhow::Result<bool>, claude: impl FnOnce() -> Check) -> Check`
  - `pub fn claude_meetings_check(enabled: bool, kind: RepoKind) -> Option<Check>`

**Behaviour:**
- **`notes_repo_checks`:**
  - `NotRepo` is ok: `"not a git repository; notes are written but not versioned or backed up by Vairë"`.
  - `NoRemote` is a warning: `"git repository without a remote; commits locally, add a remote to back up"`.
  - `Remote` keeps today's lines, followed by the busy and stash checks for both repo kinds.
  - A missing directory still fails.
- **`extraction_check`:**
  - `Claude` uses today's claude check and the runner/job-path checks.
  - `Api` is ok `"Anthropic API key stored"` when a key is stored, fails `"no Anthropic API key stored; run `vaire auth anthropic`"` when none is, and fails `"credential store unavailable"` on `Err`.
  - `Off` is a warning: `"action items, decisions and deadlines are turned off"`.
- **`claude_meetings_check`:** enabled with a kind other than `Remote` is a fail: `"needs a notes folder that is a git repository with a remote; turn it off in the settings or use such a repository"`.
- **Optional key validation:** a free request with a short timeout. Builder's call; if added, a 401 is a fail and a network error is a warning.

- [ ] **Step 1: Write failing unit tests:**
  - Replace `notes_repo_not_a_repo_fails` with `plain_folder_is_ok` (expected text as above).
  - Replace `notes_repo_needs_a_remote` with `repo_without_remote_warns`.
  - `extraction_check` covers each mode, plus `Api` with `Ok(false)` and with `Err`.
  - `claude_meetings_check` covers each kind.
- [ ] **Step 2:** Run and see them fail; implement; `env -u ANTHROPIC_API_KEY cargo test` passes. Commit: `doctor: checks for extraction modes and plain notes folders`.

### Task 7: README guides and the install check

**Files:**
- Modify: `README.md`
- Create: `.github/workflows/install-guide.yml`

- [ ] **Step 1: Write three new README sections** for non-developers, keeping the README's existing voice.
  - **"Keeping your notes in a private GitHub repository (optional)."**
    - What it gives you: history and an off-machine backup.
    - GitHub Desktop as the main path: create a private repository, clone it, and point `notes_repo_path` at the clone.
    - `gh repo create notes --private --clone` as the terminal alternative.
    - Vairë then commits and pushes after each run.
  - **"Using an Anthropic API key instead of Claude Code."**
    - Get a key at console.anthropic.com → API keys. Usage is billed to that account, per use.
    - Run `vaire auth anthropic` and paste the key. Nothing shows as you paste.
    - Set `mode = "api"` under `[extraction]` and run `vaire doctor`.
    - `vaire auth anthropic --remove` removes the key.
    - Never paste the key into the settings file.
  - **"Installing on Windows" and "Installing on Linux".** These replace the one-line "Someone comfortable with Rust" note, using the exact steps in the spec's guide 3:
    - rustup.
    - The C++ build tools on Windows. `build-essential curl` on Debian/Ubuntu, with the `dnf` equivalent on Fedora.
    - `cargo install --git https://github.com/magia-practica/vaire --locked`, then `vaire --version`.
    - Where the program lands.
    - The Linux desktop-keyring note.
    - Updating with `--force` and then `vaire install-schedule`.
    - "Installers will be on the Releases page later."
  - Update the settings reference with `extraction.mode`, and the "Before you start" list (git and `claude` are now optional).
- [ ] **Step 2: Humanize.** Run `python3 ~/.claude/plugins/cache/39-humanizer/39-humanizer/0.3.0/skills/39-humanizer/scripts/check.py README.md`. Expected: `0 strong`. Fix any strong hits.
- [ ] **Step 3: Create `.github/workflows/install-guide.yml`.**
  - Triggers: `workflow_dispatch`, plus `pull_request` with `paths: [README.md, Cargo.lock, .github/workflows/install-guide.yml]`. A dispatch-only workflow can't run before it reaches the default branch.
  - `permissions: contents: read`, GitHub-hosted runners only.
  - Job `linux`: `runs-on: ubuntu-latest`, `container: ubuntu:24.04`. It runs the README's Linux commands verbatim, with the rustup one-liner using `-y` and `$HOME/.cargo/bin` added to PATH. It ends with `vaire --version`.
  - Job `windows`: `runs-on: windows-latest`. It runs `rustup-init.exe -y` if `cargo` is missing, then the README's `cargo install` line and `vaire --version`.
  - The workflow's install line points at the code under test, so it can run before merge: `--git ${{ github.event.pull_request.head.repo.clone_url || format('https://github.com/{0}', github.repository) }} --branch ${{ github.head_ref || github.ref_name }}`. That detail lives only in the workflow; the README line stays branch-free.
- [ ] **Step 4:** Commit and push the branch, and open the PR so the `pull_request` trigger runs. Watch it with `gh run watch`.
  - Expected: both jobs green.
  - If Linux fails for a missing package (for example `cmake` for `aws-lc-sys`), add it to the README's `apt` line and the workflow, and rerun.
  - Record in the PR description that Windows was checked on a hosted runner, not a clean machine.
- [ ] **Step 5:** Commit: `README: optional git, API key and Windows/Linux install guides`.
