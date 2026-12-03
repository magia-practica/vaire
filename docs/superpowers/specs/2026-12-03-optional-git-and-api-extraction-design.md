# Optional git and API-key extraction: design

Date: 2026-12-03. Status: draft for review. Calls marked *(call)* were made by the designer after the builder check and are open to correction.

## Why

Vairë is going to be downloaded by people who are not software developers. Today a new user needs two things before Vairë does anything useful:

1. a notes folder that is a git repository with a remote it can push to, and
2. the Claude Code CLI (`claude`), installed and signed in, for extracting action items, decisions and deadlines.

Both stop non-developers. This project removes them as hard requirements. It is the first of three:

1. **This project:** optional git, and three extraction modes (Claude Code CLI, Anthropic API key, off), plus user guides.
2. A tray/menu-bar app built with Tauri 2: first-run setup, status, "Sync now" and Settings, including the interval. It reuses the `vaire` crate and keeps the hourly scheduled `vaire sync` job. It gets its own design.
3. Signed release downloads: a notarized, stapled `.dmg` (Developer ID, bundle ID `com.ignotietquasiocculti.vaire`), plus a Windows `.msi` and a Linux `.AppImage`/`.deb`, mostly from Tauri's bundler. It gets its own design.

Project 1 must not depend on 2 or 3. But its new pieces (storing the API key, the per-mode checks) should be library functions the app can call, not only CLI code.

## Goals

- **Any folder can be the notes folder.** That includes a plain folder, an Obsidian vault, or a folder synced by Dropbox, iCloud or OneDrive. Git is used only when the folder is a git repository.
- **Extraction works without the `claude` CLI**, using an Anthropic API key the user pastes in once.
- **Extraction can be turned off.** Notes are still written, just without the action items, decisions and deadlines summary.
- **The README has plain-language guides** for (a) keeping notes in a private GitHub repository, (b) getting and adding an Anthropic API key, and (c) building and installing Vairë on Windows and Linux, which have no downloads until project 3.

## Non-goals

- Any GUI (project 2) and any packaging or signing (project 3).
- Other model providers.
- Changing how the `claude` CLI mode works today.
- Setting up the Claude Meetings cloud exporter for other users. That stays a power-user feature (see "Claude Meetings without git").

## Anti-goals

These count as failures even if everything else works:

- The API key appears in `config.toml`, a log, an error message, a note, the run report, or a process argument list.
- Meeting content appears in logs or errors. Existing rule: log counts, IDs and errors only.
- A user who keeps today's setup (`claude` CLI plus a git repo with a remote) sees any change in behaviour or output.
- A non-repo notes folder produces errors on every run.

## Decisions

### Extraction modes

New `[extraction]` key `mode`, with three values:

| `mode` | What runs | Needs |
|---|---|---|
| `"claude"` (default) | today's `ClaudeCli` (`claude -p` with the isolation flags in `extract.rs`) | `runner` on PATH, signed in |
| `"api"` | a new `AnthropicApi` extractor that calls the Messages API directly over HTTPS | an API key stored with `vaire auth anthropic` |
| `"off"` | no extraction | nothing |

- When `mode` is missing, it means `"claude"`, so existing configs behave exactly as before. Any other value is a config error naming `extraction.mode`, like the existing `calendar.provider` check. *(call)* `model` applies to both `claude` and `api`. `runner` applies only to `claude`.
- The `vaire init` template documents all three modes in comments and keeps `mode = "claude"`. The tray app will ask the user instead (project 2).
- **API mode:** `POST https://api.anthropic.com/v1/messages` with `reqwest`, which the crate already uses with rustls. Rust has no official Anthropic SDK, so this is raw HTTP.
  - Headers: `x-api-key`, `anthropic-version: 2023-06-01`, `content-type: application/json`.
  - The body sends the same prompt `build_prompt` produces today, as a single user message, with `model` from config.
  - The reply's text is parsed by the same parser the CLI path uses, so the two modes produce identical `Extraction` values for identical model output.
  - The `Extractor` trait stays synchronous, and the call runs inside the existing `spawn_blocking`. How the HTTP call is made from there is the builder's call: the `reqwest` `blocking` feature, or the runtime handle's `block_on`. *(call)*
  - Retries mirror the CLI path's two attempts *(call)*. A 400, 401 or 403 is not retried. Everything else is retried once: 429, 529, 5xx, timeouts, network errors and `Invalid`. Before the retry, wait `retry-after` when present (capped at 60 s), otherwise 10 s.
  - The CLI path's timeout (180 s) applies to each attempt, not to both attempts together.
  - Errors map onto the existing content-free `ExtractError` variants: `Failed("http <status>")`, `Timeout`, `Invalid`. Response bodies are never logged or included in an error.
  - Builder's call: whether to use structured JSON output and what `max_tokens` to use. Check current Anthropic API documentation before using any feature beyond a plain Messages call; do not guess field names.
- **The input hash is unchanged.** It already covers prompt version, model and notes, so switching between `claude` and `api` with the same model does not re-extract meetings.
- **Off mode** *(call)*: `extract()` is skipped entirely. It is not replaced by a no-op extractor, because one that returns empty lists would wipe existing ones.
  - A **new** file gets no action items, decisions or deadlines sections. They are left out, not shown empty.
  - An **existing** file keeps whatever sections it already has, exactly as on disk, including ticked checkboxes. Switching to off never deletes anything a user has seen or ticked.
  - The stored `extraction_hash` is left as it is.
  - When extraction is turned back on, the existing hash check does the rest. Unchanged notes keep their sections, changed notes are re-extracted, and new files get extracted. Final files are left alone (consistent with today's immutability rule).
  - A meeting counts as "extracted" for finalizing, so files still go final on schedule.
  - `parse_existing`/`parse_lists` must accept a file that has none of the three sections.
- **API mode with no key stored** *(call)*:
  - It behaves like `claude` mode when the runner is missing today.
  - Instead of an error per meeting, there is one run-level error: "extraction: no Anthropic API key stored; run `vaire auth anthropic`". No request is made.
  - Meetings don't count as extracted, so they don't finalize early on missing data. The existing 14-day cap still applies.
  - The run isn't marked degraded.

### Storing the API key

- `vaire auth anthropic` reads the key from standard input with no echo when stdin is a terminal, so it never appears in the argument list or shell history. It stores the key in the OS credential store through the existing `auth::store` (service `vaire`, key `anthropic`). It prints only `stored`. With `--remove`, it deletes the key.
- It does a light shape check before storing: the key is non-empty, has no whitespace inside, and starts with `sk-ant-`. It does not make a network call.
- A library function such as `auth::anthropic::store_key(&str)` / `remove_key()` / `has_key()` does the work, for the tray app to call later.
- `ANTHROPIC_API_KEY` in the environment is **not** read. A stray one has broken local runs before, and the credential store is the single source.

### Optional git

How sync behaves depends on what the notes folder is:

| Notes folder | Pull | Commit | Push |
|---|---|---|---|
| Not a git repository | skipped | skipped | skipped |
| Git repository, no remote | skipped | yes | skipped |
| Git repository with a remote (today) | yes | yes | yes |

- "Is a repository" means `notes_repo_path` is the **root** of a git work tree, so `git rev-parse --show-toplevel` equals the folder *(call)*. A notes folder that only sits somewhere inside another repository, such as a dotfiles or home-folder repo, counts as "not a git repository". Vairë must never commit into a repo the user didn't point it at. The check runs at the start of each run, so a user can `git init` later and Vairë picks it up.
- "Has a remote" means today's `Git::has_remote()`. A repo with a remote but no upstream branch keeps today's behaviour: the push reports "no upstream to push to" as an error. *(call)*
- Skipping git for these reasons is normal and is never reported as an error in the run report. A **skipped** pull is not a **failed** pull: it never sets `inbox_stale` or `degraded`. Failures inside an actual git step are still reported, and still degrade the run, exactly as today.
- The config key stays `notes_repo_path` so existing configs keep working. The init template's comment changes to "The folder for your notes. It can be a git repository, but doesn't have to be." Builder's call: accepting `notes_path` as an alias.

### Claude Meetings without git

The Claude Meetings source reads files the cloud exporter pushes to the notes repository's remote, which arrive through the pull. So:

- If the notes folder isn't a repository with a remote, Claude Meetings can't receive anything. When it is enabled in that case, `doctor` reports a **fail** for it, with the fix "turn it off in settings, or use a git repository with a remote".
- `sync` skips the source and adds one content-free line to the run report's `warnings`, not `errors` *(call)*. It does not mark the run degraded on that account. This keeps a plain folder with an old config from showing errors on every run.
- The `vaire init` template sets `[sources.claude_meetings] enabled = false` for new configs, with a comment pointing to the cloud exporter docs. Existing configs are untouched.

### Doctor

`doctor` gets per-mode and per-folder checks:

- **Extraction, `claude`:** today's runner check.
- **Extraction, `api`:** ok when a key is stored, fail when none is. Builder's call: an optional key validation with a free request (for example listing models) under a short timeout. If added, a 401 is a fail and network errors are a warning.
- **Extraction, `off`:** a warning, "action items, decisions and deadlines are turned off".
- **Notes folder:**
  - Not a repo: ok, with "not a git repository; notes are written but not versioned or backed up by Vairë".
  - Repo without a remote: a warning, "commits locally; add a remote to back up".
  - Repo with a remote: today's checks.
  - The existing "not a git repository" and "no remote" failures go away, except as described for Claude Meetings above.

### User guides (README)

Three new sections, written for non-developers and run through the humanizer like the rest of the README:

1. **"Keeping your notes in a private GitHub repository (optional)."**
   - What it gives you: history and an off-machine backup.
   - Creating a private repository and cloning it, with GitHub Desktop as the main path because it needs no terminal. A short `gh repo create --private --clone` alternative.
   - Pointing `notes_repo_path` at the clone.
   - That Vairë then commits and pushes after each run.
2. **"Using an Anthropic API key instead of Claude Code."**
   - Creating a key in the Anthropic Console (console.anthropic.com → API keys).
   - That API use is billed to that account, per use.
   - Running `vaire auth anthropic` and pasting the key.
   - Setting `mode = "api"` under `[extraction]`, then `vaire doctor`.
   - Removing the key with `vaire auth anthropic --remove`.
   - Never pasting the key into the settings file.

3. **"Installing on Windows" and "Installing on Linux."** These replace the README's current one-line "Someone comfortable with Rust can build it" note. The steps are for a non-developer and use `cargo install`, so there is no clone and no separate git install. The program lands in Cargo's bin folder, which rustup puts on PATH, and the schedule runs it from there.
   - **Windows:**
     1. Download `rustup-init.exe` from rustup.rs and run it, accepting the defaults. If it offers to install the Visual Studio C++ build tools, accept. Otherwise install "Build Tools for Visual Studio" with the "Desktop development with C++" workload first. The guide says which.
     2. Open a new PowerShell window.
     3. Run `cargo install --git https://github.com/magia-practica/vaire --locked`.
     4. Check it with `vaire --version`. This project adds `--version`, which prints the crate version, because the guides and support requests need it *(call)*.
     5. The program is `%USERPROFILE%\.cargo\bin\vaire.exe`.
   - **Linux:**
     1. Install a C compiler and curl: `sudo apt install build-essential curl` on Debian/Ubuntu, and the `dnf` equivalent on Fedora.
     2. Install Rust with the rustup one-liner from rustup.rs, then open a new terminal.
     3. Run the same `cargo install` line.
     4. The program is `~/.cargo/bin/vaire`.
     5. Vairë stores sign-ins in the desktop keyring (Secret Service: GNOME Keyring or KWallet). Headless machines without one can't store sign-ins, and the guide says so.
   - **Updating:** run the same `cargo install` line with `--force`, then `vaire install-schedule` again.
   - The commands in the guides are verified, not assumed:
     - Linux steps are run start to finish in a fresh `ubuntu:24.04` container.
     - Windows steps are run on a clean Windows machine or VM if one is available. Otherwise they run on a GitHub-hosted `windows-latest` runner, and the PR says which.
     - Any extra package the build turns out to need, such as `cmake` or NASM for `aws-lc-sys`, goes into the guide.
     - The README also says to come back for the installers once they're on the Releases page (project 3).

The settings reference lists `extraction.mode`.

## Constraints

- **Cross-platform:** macOS, Windows, Linux. The credential store is the OS one already used through `keyring` (macOS keychain, Windows Credential Manager, Linux Secret Service).
- **The repo is public.** Fixtures use the existing fictional Dostoyevsky names and `example.com` addresses. No real keys, including in tests: use an obviously fake `sk-ant-test-...` value.
- **Tests:**
  - API mode is tested against a local fake HTTP server, never the real API: success, 429-then-success, 401, timeout, and malformed body.
  - The no-repo and repo-without-remote paths are tested at the level `tests/sync.rs` uses today.
  - Off mode is tested through rendering, which must leave the sections out, and finalizing.
- **No behaviour change for the current setup:** the existing tests and golden files pass unchanged.
- `cargo test` passes on all three CI platforms.
- Model IDs: the default `claude-sonnet-5-5` is a valid Anthropic API model ID, so the same `model` value works in both modes.

## Left to the builder

- Module layout for the new extractor and auth helper.
- Structured output and `max_tokens` (see API mode).
- The optional key validation in `doctor`.
- The `notes_path` alias.
- Exact wording of doctor lines and README prose, within the meanings above.
