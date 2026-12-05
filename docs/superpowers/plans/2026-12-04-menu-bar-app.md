# Vairë menu-bar app and desktop installers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Tauri 2 menu-bar app (setup, status, Sync now, Settings) that wraps the bundled `vaire` CLI, shipped as a macOS dmg, Windows `.msi` and Linux `.deb`/`.AppImage`.

**Architecture:** The repo becomes a Cargo workspace: the `vaire` crate stays at the root, and a new `app/` crate (`vaire-menubar`, Tauri 2, Svelte 5 frontend in `app/ui/`) depends on the `vaire` library. The GUI runs the bundled `vaire` program for every sync, sign-in, secret, check and schedule change, reads `last-run.json` and `running.json` from the state directory for status, and edits `config.toml` itself with `toml_edit`. The CLI gains the status file, `--json` outputs, a configurable interval, `auth google --client-file` and `auth calendar`.

**Tech Stack:** Rust 1.89+, Tauri 2 (plugins: dialog, opener, autostart), `toml_edit`, `iana-time-zone`, Svelte 5 + TypeScript + Vite, Node 24 (`actions/setup-node`), WiX via the Tauri bundler, release-please.

**Spec:** `docs/superpowers/specs/2026-12-04-menu-bar-app-design.md` (approved 2026-12-04). Read it before any task.

## Global Constraints

- The repo is public. Fixtures and examples use Dostoyevsky names and `example.com`; never real names, emails, meeting titles or IDs.
- Never log, print or store meeting titles or content. Status files, JSON outputs and GUI logs carry counts, keys, source names and content-free errors only.
- No token, password or API key is stored, logged or kept in the webview. The API key the person types goes from the webview to one Tauri command, straight to `vaire auth anthropic` on stdin, and is dropped.
- The GUI never reads or writes the credential store (keychain). Only the `vaire` program does.
- Sources are read-only.
- The sidecar lands at `Vaire.app/Contents/MacOS/vaire` on macOS, beside `vaire-menubar.exe` in `%ProgramFiles%\Vaire\` on Windows, `/usr/bin/vaire` and `/usr/bin/vaire-menubar` from the `.deb`. The GUI binary is named `vaire-menubar` everywhere.
- The macOS bundle ID stays `com.ignotietquasiocculti.vaire`. The sidecar keeps the code-signing identifier `com.ignotietquasiocculti.vaire` and today's Developer ID team. Task 7 settled on one identifier: the bundle, and so the GUI, is `com.ignotietquasiocculti.vaire` as well (see `docs/superpowers/notes/2026-12-04-macos-layout.md`).
- Schedule label `com.ignotietquasiocculti.vaire`, legacy label `io.github.codefriar.vaire` (auto-removed), keychain service `vaire`: unchanged.
- `[schedule] interval_minutes`: default 60; allowed 15, 30, 60, 120, 240; anything else is a config error.
- One version for the root crate and `app/`, bumped by release-please. `app/tauri.conf.json` has no `version` key (Tauri then takes the app crate's).
- Conventional commits. `feat:`/`fix:` cut releases; use `ci:`, `test:`, `docs:`, `chore:` for changes that shouldn't. Commit trailers: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Claude-Session: https://claude.ai/code/session_019LifQ1LDfMXqfhyyZBgpZk`.
- Tests: `env -u ANTHROPIC_API_KEY cargo test` (root), `cargo test -p vaire-menubar` (app; needs `app/ui/dist` built first), `npm --prefix app/ui run check` (svelte-check).
- Never read `*.p12`, `*.pem` or `.env`. Never force-push, rebase or merge without asking Kevin in chat.

## Rulings made while planning (spec silent or under-specified)

- **systemd uses `OnCalendar`, not `OnUnitActiveSec`.** `Persistent=true` (catch up after sleep) only works with `OnCalendar`. Mapping: 15 `*:0/15`, 30 `*:0/30`, 60 `hourly`, 120 `0/2:00`, 240 `0/4:00`.
- **New `vaire auth calendar`** (macOS: requests EventKit access and exits 0 if granted, 1 if not; elsewhere prints "not needed" and exits 0). Setup step 3 runs it, so the program that reads the calendar on schedule is the one that asks (spec risk 1).
- **`running.json`** in the state dir, written by `sync::run` after it takes the lock and removed when the run ends; treated as stale after 2 hours. It lets the menu show "Syncing…" for a scheduled run without the GUI touching the lock (a try-lock from the GUI could make a starting scheduled run skip).
- **`Condition::menu_text()`** in `notify.rs`: the same conditions in wording with no terminal commands, for the menu. `text()` is unchanged.
- **The GUI reads `last-run.json`/`running.json` directly** through `vaire::status` (polling mtime every 5 s; spec asks for at least every 30 s) and runs `vaire status --json` only at launch and after schedule changes.
- **Setup prefills `timezone`** from the system (`iana-time-zone`); the template's `America/Los_Angeles` would be wrong for most people.
- **Version bump:** release-please `extra-files` entry `{"type":"toml","path":"app/Cargo.toml","jsonpath":"$.package.version"}`.

## Review Focus

1. **A hand-edited `config.toml` with comments and unknown keys:** saving Settings must keep every comment, key order and unknown key, changing only the edited values. Test: Task 9 `apply_keeps_comments_and_unknown_keys`.
2. **Paths with spaces, non-ASCII and `~`** (this repo lives in `Vairë/`): the notes path written by setup must load back to the same path. Test: Task 9 `notes_path_with_spaces_and_diacritics_roundtrips`.
3. **Sync now while a scheduled run holds the lock:** the menu says "Already syncing" and shows that run's result when it ends, never an error. Tests: Task 2 `running_marker_is_written_only_by_the_lock_holder`, Task 10 `sync_now_while_running_reports_already_syncing`.
4. **`last-run.json` missing, truncated or from a newer version:** the menu shows "Not synced yet" or the parts it understands, never panics. Test: Task 2 `read_last_run_tolerates_garbage_and_unknown_fields`.
5. **A person outside Los Angeles:** setup writes their system zone, not the template's. Test: Task 9 `new_config_uses_given_timezone`.

## File map

- Root crate: `src/status.rs` (new: last-run and running files, `StatusReport`), `src/schedule.rs` (interval, `installed()`), `src/config.rs` (`ScheduleConfig`), `src/init.rs` (template `[schedule]`), `src/notify.rs` (`menu_text`, `from_key`), `src/doctor.rs` (`Check` serializes), `src/auth/google.rs` (`install_client_file`), `src/calendar/eventkit.rs` (`request_access_blocking`), `src/sync.rs` (running marker), `src/main.rs` (new flags and commands).
- `Cargo.toml` gains `[workspace] members = [".", "app"]`.
- `app/`: `Cargo.toml`, `build.rs`, `tauri.conf.json`, `capabilities/default.json`, `icons/`, `binaries/` (git-ignored sidecar staging), `src/main.rs`, `src/lib.rs` (Tauri setup and commands), `src/cli.rs` (find and run the sidecar), `src/config_edit.rs`, `src/menu.rs` (menu model and tray), `src/prefs.rs` (GUI-only prefs: declined schedule prompt).
- `app/ui/`: Vite + Svelte 5 + TS. `src/windows/Setup.svelte`, `Settings.svelte`, `Checks.svelte`, `Status.svelte`; `src/lib/GoogleGuide.svelte`, `src/lib/api.ts` (typed `invoke` wrappers).
- `scripts/stage-sidecar.sh` (new), `scripts/build-macos-app.sh` (rewritten per Task 7), `.github/workflows/build.yml`, `ci.yml`, `release-please-config.json`, `README.md`.

---

### Task 1: Configurable sync interval

**Files:** Modify `src/config.rs`, `src/init.rs`, `src/schedule.rs`. Tests in the same files.

**Interfaces:**
- Produces: `config::ScheduleConfig { pub interval_minutes: u32 }` (Default 60), `Config.schedule: ScheduleConfig`, `ConfigError::BadInterval(u32)` with message `schedule.interval_minutes must be 15, 30, 60, 120 or 240, not {0}`, `pub const ALLOWED_INTERVALS: [u32; 5] = [15, 30, 60, 120, 240]` in `config.rs`.
- `launchd_plist(exe, log_dir, path_env, config, interval_minutes: u32)`, `systemd_units(exe, runner_dir, config, interval_minutes: u32)`, `schtasks_args(exe, config, interval_minutes: u32)`, `schtasks_xml(exe, config, interval_minutes: u32)`. `INTERVAL_SECS` is removed.

- [ ] **Step 1: Failing tests.** In `config.rs`: `interval_defaults_to_60` (minimal config → 60), `interval_120_parses`, `interval_45_is_an_error` (`matches!(err, ConfigError::BadInterval(45))`). In `init.rs`: extend `init_writes_defaults` so the template contains `[schedule]\ninterval_minutes = 60` and still equals defaults. In `schedule.rs`: update existing tests to pass `60` and assert unchanged output; add `launchd_interval_15` (`<integer>900</integer>`), `systemd_interval_mapping` (15→`OnCalendar=*:0/15`, 30→`*:0/30`, 60→`hourly`, 120→`0/2:00`, 240→`0/4:00`; timer `Description=Run the Vairë meeting notes sync every 15 minutes` for 15 and `...hourly` for 60), `schtasks_interval_mapping` (XML `PT15M`, `PT30M`, `PT1H`, `PT2H`, `PT4H`; args 15→`/SC MINUTE /MO 15`, 60→`/SC HOURLY` with no `/MO` (existing test unchanged), 240→`/SC HOURLY /MO 4`).
- [ ] **Step 2:** `env -u ANTHROPIC_API_KEY cargo test config:: init:: schedule::` → FAIL (compile errors on new signatures).
- [ ] **Step 3: Implement.** Raw config gets `#[serde(default)] schedule: ScheduleConfig`; validate against `ALLOWED_INTERVALS` in `load_config`. Template gains, after the Notes section:
  ```toml
  # ---- Schedule -------------------------------------------------------------
  [schedule]
  # How often the scheduled sync runs, in minutes: 15, 30, 60, 120 or 240.
  # Run `vaire install-schedule` again after changing it.
  interval_minutes = 60
  ```
  `install_*` pass `plan.cfg.schedule.interval_minutes`; success messages say `every N minutes` (or `hourly` for 60).
- [ ] **Step 4:** Same command → PASS; then full `env -u ANTHROPIC_API_KEY cargo test` → PASS.
- [ ] **Step 5:** Commit `feat: configurable sync interval ([schedule] interval_minutes)`.

### Task 2: Last-run and running status files

**Files:** Create `src/status.rs`; modify `src/lib.rs`, `src/sync.rs` (lock section, ~line 802), `src/main.rs` (`sync`).

**Interfaces:**
- Produces in `vaire::status`:
  - `pub const LAST_RUN_FILE: &str = "last-run.json"; pub const RUNNING_FILE: &str = "running.json"; pub const RUNNING_STALE_HOURS: i64 = 2;`
  - `#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)] pub enum Outcome { Ok, Degraded, Failed, SkippedLocked }` serialized snake_case (`ok`, `degraded`, `failed`, `skipped_locked`).
  - `pub struct LastRun { pub started_at: DateTime<FixedOffset>, pub finished_at: DateTime<FixedOffset>, pub outcome: Outcome, pub written: usize, pub moved: usize, pub unchanged: usize, pub skipped_final: usize, pub skipped_live_edit: usize, pub errors: usize, pub warnings: usize, pub per_source: BTreeMap<String, String>, pub conditions: Vec<String> }` (Serialize + Deserialize, `#[serde(default)]` on every field except the timestamps and outcome; unknown fields ignored).
  - `pub fn from_report(r: &RunReport, started: DateTime<FixedOffset>, finished: DateTime<FixedOffset>) -> LastRun` — outcome `SkippedLocked` if `another_run_active`, else `Degraded` if `r.degraded` or any error, else `Ok`; `conditions` = `notify::conditions_in_report(r)` keys; `per_source` keys/values are the snake_case serializations of `SourceName`/`SourceStatus`.
  - `pub fn from_fatal(error_text: &str, started, finished) -> LastRun` — `Failed`, conditions from `notify::fatal_conditions`, all counts 0, error text NOT stored.
  - `pub fn write_last_run(state_dir: &Path, run: &LastRun) -> Result<()>` — atomic (temp file in `state_dir` + rename). A `SkippedLocked` result is not written (it would hide the real run's result).
  - `pub fn read_last_run(state_dir: &Path) -> Option<LastRun>` — `None` on missing or unparsable.
  - `pub struct RunningGuard` (removes `running.json` on Drop); `pub fn mark_running(state_dir: &Path, now: DateTime<FixedOffset>) -> Result<RunningGuard>`; `pub fn running_since(state_dir: &Path, now: DateTime<FixedOffset>) -> Option<DateTime<FixedOffset>>` (`None` if missing, unparsable or older than `RUNNING_STALE_HOURS`).

- [ ] **Step 1: Failing tests** in `status.rs`: `outcome_from_report` (degraded, errors, locked, clean cases), `fatal_run_stores_no_error_text` (serialized JSON does not contain the input text `"Raskolnikov's notes"`), `write_then_read_roundtrips`, `locked_runs_are_not_written` (existing file unchanged), `read_last_run_tolerates_garbage_and_unknown_fields` (garbage → `None`; valid JSON plus `"future_field": 1` and missing `per_source` → `Some`), `running_since_ignores_stale_markers` (3 h old → `None`, 10 min → `Some`), `guard_removes_marker`. In `sync.rs` tests: `running_marker_is_written_only_by_the_lock_holder` — hold the lock file with `fd_lock` from the test, call `run` with fakes, assert `report.another_run_active` and that `running.json` does not exist.
- [ ] **Step 2:** `env -u ANTHROPIC_API_KEY cargo test status:: sync::` → FAIL.
- [ ] **Step 3: Implement** `status.rs`. In `sync::run`, right after `_guard` is taken: `let _running = crate::status::mark_running(&deps.state_dir, now)?;`. In `main.rs` `sync`: record `started = Local::now()` before the run; after it, `write_last_run(&state_dir, &from_report(..))` or `from_fatal(..)`; a write failure is logged (`tracing::warn!`) and does not change the exit code.
- [ ] **Step 4:** Tests PASS; full suite PASS.
- [ ] **Step 5:** Commit `feat: write last-run.json and running.json for status`.

### Task 3: Read the installed schedule

**Files:** Modify `src/schedule.rs`.

**Interfaces:**
- Produces: `#[derive(Serialize, Debug, PartialEq)] pub struct InstalledSchedule { pub program: PathBuf, pub interval_minutes: Option<u32> }`; `pub fn parse_launchd(xml: &str) -> Option<InstalledSchedule>` (first `ProgramArguments` string, `StartInterval`/60); `pub fn parse_systemd(service: &str, timer: &str) -> Option<InstalledSchedule>` (first `ExecStart` word, unquoted per `systemd_quote`'s rules; interval by reversing Task 1's `OnCalendar` map, `None` if unrecognised); `pub fn parse_schtasks_xml(xml: &str) -> Option<InstalledSchedule>` (`<Command>`, `<Interval>`); `pub fn installed() -> Option<InstalledSchedule>` (reads the plist / unit files / `schtasks /Query /TN vaire /XML`, never fails loudly).

- [ ] **Step 1: Failing tests:** each parser round-trips its generator's output for intervals 15 and 240 and a path with a space and `&`; `parse_launchd` of the legacy-shaped plist (no `StartInterval`) gives `interval_minutes: None`; garbage → `None`.
- [ ] **Step 2:** `cargo test schedule::` → FAIL.
- [ ] **Step 3:** Implement with `quick_xml` (already a dependency) for plist/XML; plain line parsing for systemd. Decode the UTF-16 output of `schtasks /Query /XML` when it has a BOM.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat: read back the installed schedule`.

### Task 4: `doctor --json` and `status --json`

**Files:** Modify `src/doctor.rs`, `src/status.rs`, `src/main.rs`.

**Interfaces:**
- Consumes: Task 2 `read_last_run`, `running_since`; Task 3 `installed()`.
- Produces: `doctor --json` prints one JSON object per line: `{"level":"ok"|"warn"|"fail","name":…,"detail":…}` (`Check` gets `Serialize` with `text` renamed to `detail`, `Level` lowercase). Exit code as today.
- `status::StatusReport { app_version: String, config_path: Option<PathBuf>, config_ok: bool, config_error: Option<String>, notes_path: Option<PathBuf>, last_run: Option<LastRun>, running_since: Option<DateTime<FixedOffset>>, schedule: Option<InstalledSchedule> }` (Serialize + Deserialize; the app crate deserializes it). `pub fn status_report(config_path: Option<&Path>, state_dir: &Path, schedule: Option<InstalledSchedule>, now) -> StatusReport`.
- `vaire status --json [--config PATH]` prints it pretty; exits 0 even when the config fails to load. Plain `vaire status` (no `--json`) prints a short human summary of the same fields. Add both and `doctor --json` to `USAGE`.

- [ ] **Step 1: Failing tests:** `check_serializes_as_level_name_detail`; `status_report_with_missing_config` (`config_ok: false`, `config_error` set, `last_run` read anyway); `status_report_reads_last_run_and_schedule`. Add an integration test `tests/cli_json.rs` running the built binary: `vaire status --json --config <tempdir>/missing.toml` with `XDG_STATE_HOME` pointed at a tempdir → exit 0, valid JSON, `config_ok == false`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement. `doctor` takes `[--json] [--config PATH]` in any order.
- [ ] **Step 4:** PASS (full suite).
- [ ] **Step 5:** Commit `feat: doctor --json and status --json`.

### Task 5: Sign-ins without a terminal; `--client-file`; `auth calendar`; menu wording

**Files:** Modify `src/auth/google.rs`, `src/calendar/eventkit.rs`, `src/notify.rs`, `src/main.rs`.

**Interfaces:**
- `pub fn install_client_file(src: &Path, dest: &Path) -> Result<()>` in `auth::google`: `ClientFile::load(src)` must succeed (it requires the `installed` key, i.e. a Desktop-app client; the error says "this is not a Google 'Desktop app' client file" when the JSON has `web` instead); creates the parent dir; writes with mode 0o600 on Unix.
- `vaire auth google [--config PATH] [--client-file PATH]`: with `--client-file`, installs to the config's `google.client_file` or `default_client_file()`, then signs in.
- `pub fn request_access_blocking() -> anyhow::Result<bool>` in `calendar::eventkit` (macOS only), wrapping the existing `request_access`. `vaire auth calendar` prints `Calendar: access granted` (exit 0) or `Calendar: access denied — allow Vairë in System Settings → Privacy & Security → Calendars` (exit 1); off macOS prints `Calendar: no permission needed on this system` (exit 0).
- `Condition::menu_text(self) -> &'static str` and `Condition::from_key(&str) -> Option<Condition>`. Menu texts: `Granola needs signing in again`, `Google needs signing in again`, `The notes folder's git repository was busy`, `Pulling the notes repository failed`, `Notes were not committed or pushed`, `Action items skipped: the extraction command could not start`, `Action items skipped: the Anthropic API key is missing or was rejected`, `The last sync failed`.
- Both browser sign-ins print the URL on stdout (Google already does; make Granola match: `Sign in to Granola in your browser. If it does not open, visit:\n{url}`) and never read stdin.

- [ ] **Step 1: Failing tests:** `install_client_file_accepts_installed_and_sets_0600` (unix), `install_client_file_rejects_web_client` (error text contains `Desktop app`), `menu_text_has_no_commands` (no condition's `menu_text` contains `` ` `` or `vaire `), `from_key_roundtrips_every_condition`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** PASS. Manual check on this Mac: `vaire auth granola < /dev/null | cat` prints the URL line and opens the browser (cancel it; it times out with exit 1 and one line on stderr). Record the result in the report.
- [ ] **Step 5:** Commit `feat: auth google --client-file, auth calendar, menu wording`.

### Task 6: Workspace and a tray-only Tauri app with the sidecar staged

**Files:** Modify `Cargo.toml` (add `[workspace] members = [".", "app"]`, `resolver = "2"`), `.gitignore` (`app/binaries/`, `app/ui/node_modules/`, `app/ui/dist/`). Create `app/Cargo.toml` (package `vaire-menubar`, version equal to the root's, `vaire = { path = ".." }`, `tauri = { version = "2", features = ["tray-icon"] }`, `tauri-build`, `tauri-plugin-dialog`, `tauri-plugin-opener`, `tauri-plugin-autostart`, `toml_edit`, `iana-time-zone`, `serde`, `serde_json`, `anyhow`, `chrono`), `app/build.rs`, `app/tauri.conf.json`, `app/capabilities/default.json`, `app/icons/*` (generated with `cargo tauri icon` from a simple source SVG committed as `app/icons/source.svg`; tray template icons `tray.png`, `tray-syncing.png`, `tray-warning.png`), `app/src/main.rs`, `app/src/lib.rs`, `app/ui/` (Vite + Svelte 5 + TS scaffold with one `index.html` showing "Vairë"), `scripts/stage-sidecar.sh`.

**Interfaces:**
- `tauri.conf.json`: `productName` `Vaire`, `mainBinaryName` `vaire-menubar`, `identifier` `com.ignotietquasiocculti.vaire`, `build.frontendDist` `ui/dist`, `beforeBuildCommand` `npm --prefix ui run build`, `bundle.externalBin` `["binaries/vaire"]`, `bundle.targets` `["app","dmg","msi","deb","appimage"]`, no windows open at start, macOS `LSUIElement` true and `NSCalendarsFullAccessUsageDescription` copied from `macos/Info.plist`.
- `scripts/stage-sidecar.sh TARGET_TRIPLE [BINARY]`: copies the built CLI (default `target/$TRIPLE/release/vaire[.exe]`) to `app/binaries/vaire-$TRIPLE[.exe]`; for `universal-apple-darwin` it lipo-joins the two macOS builds.
- `vaire_menubar::run()` builds the tray with one item, `Quit Vairë menu`.

- [ ] **Step 1:** `cargo install tauri-cli --version "^2" --locked` if `cargo tauri` is missing. Scaffold the files above.
- [ ] **Step 2:** `env -u ANTHROPIC_API_KEY cargo test` at the root still runs only the `vaire` package and passes; `cargo build -p vaire --release` unchanged.
- [ ] **Step 3:** `cargo build --release -p vaire && scripts/stage-sidecar.sh aarch64-apple-darwin && (cd app && cargo tauri build --bundles app)` → `target/release/bundle/macos/Vaire.app` exists with `Contents/MacOS/vaire-menubar` and `Contents/MacOS/vaire` (triple stripped; spec risk 3). `Vaire.app/Contents/MacOS/vaire --version` prints the version. Record `ls` output in the report.
- [ ] **Step 4:** `npm --prefix app/ui run check` passes.
- [ ] **Step 5:** Commit `feat: menu-bar app skeleton with the bundled vaire`.

### Task 7: macOS layout spike (controller runs this with Kevin at the Mac)

Not for a subagent: it needs Kevin to approve the codesign keychain prompt and the Calendar prompt. Do not run `tccutil reset` on `com.ignotietquasiocculti.vaire`, and do not touch `/Applications/Vaire.app` or the real LaunchAgent.

**Files:** Create `docs/superpowers/notes/2026-12-04-macos-layout.md` (result) and, if needed, throwaway scripts in the scratchpad.

- [ ] **Step 1: Fresh grant, layout 1.** Copy Task 6's Vaire.app to the scratchpad as `VaireSpike.app` with bundle ID `com.ignotietquasiocculti.vaire.spike`. Sign the sidecar first with `codesign --force --sign "$ID" --identifier com.ignotietquasiocculti.vaire.spike --options runtime --timestamp --entitlements macos/entitlements.plist Contents/MacOS/vaire`, then the bundle (same flags, no `--identifier`). From the GUI (or `open -a`), have the GUI spawn `vaire auth calendar`; Kevin allows the prompt. Check the prompt names "Vairë". Then load a temporary LaunchAgent `com.ignotietquasiocculti.vaire.spike` running `VaireSpike.app/Contents/MacOS/vaire auth calendar` once and read its stdout: pass if `access granted` with no prompt. Unload and delete the agent.
- [ ] **Step 2: Inherited grant and keychain, layout 1.** Same layout with the real IDs (bundle `com.ignotietquasiocculti.vaire`, sidecar identifier `com.ignotietquasiocculti.vaire`), in the scratchpad. Via a temporary agent `com.ignotietquasiocculti.vaire.spike2`, run `.../vaire doctor --json` with this Mac's config: pass if the calendar, granola and google checks are `ok` and no keychain or Calendar prompt appears.
- [ ] **Step 3:** If step 1 or 2 fails, repeat them with layout 2 (spec risk 1.2: `vaire` is `CFBundleExecutable`; with no arguments and no TTY it execs `vaire-menubar` beside it), then layout 3 (`Contents/Helpers/Vaire Menu.app`). Stop at the first that passes both.
- [ ] **Step 4:** Write the note: the layout chosen, the exact codesign commands and order, `codesign -dv` identifiers, and what each step showed. If layout 2 was chosen, add its launch rule as a task before Task 15 (CLI: `main` with no args and `!stdin.is_terminal()` on macOS execs the sibling `vaire-menubar`).
- [ ] **Step 5:** Commit `docs: record the macOS bundle layout`.

### Task 8: Find and run the sidecar

**Files:** Create `app/src/cli.rs`; tests in it with a fake `vaire` shell script (unix) run via `/bin/sh` to avoid ETXTBSY.

**Interfaces:**
- `pub fn sidecar_path(current_exe: &Path, appimage: Option<&OsStr>, home: Option<&Path>) -> PathBuf` — beside `current_exe` (`vaire` / `vaire.exe`); with `$APPIMAGE` set, `home/.local/share/vaire/bin/vaire`.
- `pub fn ensure_appimage_copy(bundled: &Path, dest: &Path) -> Result<bool>` — copies when `dest` is missing or its bytes differ, sets 0o755, returns whether it copied.
- `pub struct Cli { program: PathBuf }` with `pub fn status(&self) -> Result<StatusReport>`, `pub fn doctor(&self) -> Result<Vec<Check>>` (parses JSON lines; the app defines `#[derive(Deserialize)] pub struct CheckLine { level: String, name: String, detail: String }` if `vaire::doctor::Check` can't derive Deserialize cleanly), `pub fn run(&self, args: &[&str], stdin: Option<&str>) -> Result<CliOutput>` where `CliOutput { ok: bool, stdout: String, stderr_line: String }` (last non-empty stderr line only). No stdout/stderr is logged.
- `pub fn sync_now(&self) -> Result<SyncStart>` with `enum SyncStart { Started, AlreadyRunning }`: `AlreadyRunning` when `vaire::status::running_since` is `Some`; else spawns `vaire sync` detached (stdout/stderr to null) and returns `Started`.

- [ ] **Step 1: Failing tests:** `sidecar_is_beside_the_gui`, `appimage_uses_the_local_copy`, `appimage_copy_only_when_changed`, `run_passes_stdin_and_keeps_last_stderr_line` (fake echoes stdin length, prints two stderr lines), `doctor_parses_json_lines`, `sync_now_while_running_reports_already_syncing` (write a fresh `running.json` in a temp state dir).
- [ ] **Step 2:** `cargo test -p vaire-menubar cli::` → FAIL.
- [ ] **Step 3:** Implement. `Cli::new_with_state_dir` for tests; production uses `vaire::sync::default_state_dir()`.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(app): run the bundled vaire`.

### Task 9: Config editing

**Files:** Create `app/src/config_edit.rs`.

**Interfaces:**
- `#[derive(Serialize, Deserialize, Default, Clone)] pub struct ConfigFields { owner_name, owner_emails: Option<Vec<String>>, owner_display_name, notes_repo_path: Option<PathBuf>, timezone: Option<String>, calendar_provider: Option<String>, granola, gemini, yogurt, claude_meetings: Option<bool>, extraction_mode: Option<String>, google_client_file: Option<PathBuf>, interval_minutes: Option<u32> }` (strings are `Option<String>`).
- `pub fn apply_fields(text: &str, f: &ConfigFields) -> Result<String>` — `toml_edit::DocumentMut`; sets only `Some` fields at their keys (`calendar.provider`, `sources.<n>.enabled`, `extraction.mode`, `google.client_file`, `schedule.interval_minutes`), creating missing tables; leaves everything else byte-identical.
- `pub fn new_config(f: &ConfigFields) -> Result<String>` = `apply_fields(&vaire::init::template(), f)`.
- `pub fn fields_from(cfg: &vaire::config::Config) -> ConfigFields` (all `Some`, for prefill).
- `pub fn save_validated(path: &Path, text: &str) -> Result<()>` — writes `path.with_extension("toml.new")`, `vaire::config::load_config` on it (error returned as the config error's message), then renames over `path`; removes the temp file on failure.
- `pub fn system_timezone() -> String` (`iana_time_zone::get_timezone()`, falling back to `UTC`).

- [ ] **Step 1: Failing tests:** `apply_keeps_comments_and_unknown_keys` (input with a comment line, `future_key = 1`, and a table in odd order; change `interval_minutes` only; output differs from input by exactly that value), `notes_path_with_spaces_and_diacritics_roundtrips` (`/Users/sonia/Мои заметки/Vairë notes` → `load_config` gives the same path), `new_config_uses_given_timezone` (`Europe/Lisbon`), `save_validated_rejects_bad_interval_and_keeps_old_file` (interval 45 → error mentions `interval_minutes`, original file unchanged, no `.toml.new` left).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(app): edit config.toml without losing comments`.

### Task 10: Tray menu and status

**Files:** Create `app/src/menu.rs`; modify `app/src/lib.rs`.

**Interfaces:**
- Consumes: Task 8 `Cli`, `sync_now`; Task 2 `read_last_run`, `running_since`; Task 5 `Condition::from_key`, `menu_text`.
- `pub enum Icon { Normal, Syncing, Warning }`; `pub struct MenuModel { pub icon: Icon, pub status_line: String, pub condition_lines: Vec<(String, &'static str)> /* text, settings section id */, pub sync_enabled: bool, pub sync_label: String }`.
- `pub fn menu_model(last: Option<&LastRun>, running: Option<DateTime<FixedOffset>>, schedule_mismatch: bool, now: DateTime<FixedOffset>) -> MenuModel`. Status line: `Not synced yet`; `Last sync 10:03 · 34 updated` (local `%H:%M` today, `Mon 10:03` within a week, else `3 Dec`; `updated` = written + moved); `Syncing…` while running. Sync label `Sync now`, or `Syncing…` and disabled while running. A schedule mismatch adds `Vairë is syncing with a different copy of the program` → section `schedule`. Condition section ids: granola_auth→`sources`, google_auth→`google`, extraction_*→`actions`, git_*→`notes`, sync_failed→`checks`.
- Menu items in order: status line (disabled), condition lines, separator, `Sync now`, `Open notes folder`, `Settings…`, `Run checks…`, separator, `Quit Vairë menu`. Rebuild when `last-run.json`/`running.json` mtime changes (poll every 5 s on a background thread) or after a Sync now. Sync now that returns `AlreadyRunning` shows `Already syncing` as the status line until the run ends.
- Linux: if creating the tray fails, open the `status` window instead (Task 11 provides it).

- [ ] **Step 1: Failing tests** for `menu_model`: `not_synced_yet`, `last_sync_line_formats` (today / this week / older), `running_disables_sync`, `conditions_map_to_sections`, `mismatch_adds_warning_and_icon`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement the model, then the tray wiring in `lib.rs` (`tauri::tray::TrayIconBuilder`, template icons on macOS). Open notes folder uses `tauri-plugin-opener` with `notes_path` from `vaire status --json`.
- [ ] **Step 4:** PASS. Manual: `cd app && cargo tauri dev` on this Mac shows the real last sync and Sync now updates it.
- [ ] **Step 5:** Commit `feat(app): tray menu with status and Sync now`.

### Task 11: Windows: checks and status; the Tauri command surface

**Files:** `app/src/lib.rs` (commands), `app/ui/src/lib/api.ts`, `app/ui/src/windows/Checks.svelte`, `Status.svelte`, `app/ui/src/main.ts` (route by window label), `app/capabilities/default.json`.

**Interfaces (Tauri commands, all `async`, errors as one-line strings):**
- `get_status() -> StatusReport`; `run_checks() -> Vec<CheckLine>`; `sync_now() -> "started" | "already_running"`; `open_window(label: "setup"|"settings"|"checks"|"status", section: Option<String>)`.
- `read_config() -> Option<ConfigFields>`; `save_config(fields: ConfigFields) -> Result<()>` (`apply_fields` then `save_validated`; when `interval_minutes` changed, runs `vaire install-schedule`).
- `sign_in(service: "granola"|"google"|"calendar") -> CliOutput`; `install_google_client(path: PathBuf) -> CliOutput` (runs `vaire auth google --client-file PATH`); `store_api_key(key: String) -> CliOutput` (stdin; the key is never logged or returned); `claude_ready() -> bool` (runs `claude --version` on PATH); `yogurt_installed() -> bool` (`vaire::sync::yogurt_program`-equivalent check from the default config); `git_kind(path) -> "remote"|"local"|"none"`.
- `install_schedule() -> CliOutput`; `remove_schedule() -> CliOutput` (`install-schedule --uninstall`, then disables autostart); `set_autostart(on: bool)`; `adopt_schedule() -> CliOutput`; `decline_schedule_prompt()` (stored by `prefs.rs` in `<state dir>/menubar.json` as the declined program path).
- Checks window: list with ok/warn/fail marks, a Run again button. Status window (also the GNOME fallback): the same lines as the tray plus its buttons.
- Every window follows the system light/dark theme (CSS `prefers-color-scheme`).

- [ ] **Step 1:** Rust tests for `prefs.rs` (`declined_prompt_is_remembered_per_program`). `api.ts` types mirror the Rust structs exactly (field names snake_case as serialized).
- [ ] **Step 2–4:** Implement; `cargo test -p vaire-menubar` and `npm --prefix app/ui run check` PASS. Manual: Run checks… on this Mac shows the same results as `vaire doctor`.
- [ ] **Step 5:** Commit `feat(app): checks and status windows`.

### Task 12: Google client guide

**Files:** `app/ui/src/lib/GoogleGuide.svelte`; create `docs/superpowers/notes/2026-12-04-google-client.md` (what Google's rule says, quoted, with the date checked).

- [ ] **Step 1: Check Google's current rule** at `https://developers.google.com/identity/protocols/oauth2#expiration` (and the consent-screen help page): does an External app in "Testing" get refresh tokens that expire after 7 days for Drive/Calendar scopes? Record the quote and date in the note.
- [ ] **Step 2:** Write the guide as numbered steps with links: create a project (`https://console.cloud.google.com/projectcreate`); enable the Google Drive API and Google Calendar API (`https://console.cloud.google.com/apis/library/drive.googleapis.com`, `.../calendar-json.googleapis.com`); consent screen External, add yourself as a test user; create an OAuth client of type "Desktop app" (`https://console.cloud.google.com/apis/credentials`); download its JSON. If step 1 confirmed the 7-day expiry: add "Publish the app (Audience → Publish app). Google will show an 'unverified app' screen when you sign in; choose Advanced → Go to (your app name). You only do this once." Then a `Choose the downloaded file…` button (dialog plugin, `.json` filter) calling `install_google_client`, and `Sign in with Google` calling `sign_in("google")`, each showing the CLI's one-line result.
- [ ] **Step 3:** `npm --prefix app/ui run check` PASS.
- [ ] **Step 4:** Commit `feat(app): guide for creating your own Google client`.

### Task 13: First-run setup

**Files:** `app/ui/src/windows/Setup.svelte` (+ one component per step under `app/ui/src/setup/`); `app/src/lib.rs` (open `setup` at launch when `get_status().config_ok` is false and no config file exists).

Follow spec "First-run setup" steps 1–8 exactly, with these specifics:
- Step 1 prefills name from `vaire::init` account lookup (expose `vaire::init::account_full_name` as `pub`), emails as a list editor (at least one required).
- Step 2 shows `git_kind` text: remote → "Each sync will also be committed and pushed."; local → "Each sync will be committed (no remote to push to)."; none → "A plain folder: notes are written, nothing is committed."
- Step 3: macOS default `eventkit` with an `Allow calendar access` button → `sign_in("calendar")`; other OSes only `google`.
- Step 4: Yogurt shown only if `yogurt_installed()`; Claude Meetings under "Advanced" and only enabled when `git_kind == "remote"`.
- Step 5 appears only when step 3 is Google or Gemini is on; embeds `GoogleGuide`.
- Step 6: three choices; `claude_ready()` decides the hint; the API-key field calls `store_api_key` and clears itself.
- Step 7: before running checks, writes the config (`new_config` + `save_validated`, `timezone` = `system_timezone()`); runs `run_checks`; failing lines link to their step (map by check name: `config`/`notes repo`→2, `calendar`→3, `granola`/`yogurt`/`claude meetings`→4, `google client file`/`google`→5, `extraction`/`claude`→6); Continue disabled while any `fail`.
- Step 8: interval select (15/30/60/120/240 minutes, default 60, labelled "Every 15 minutes" … "Every 4 hours"), start-at-login checkbox (default on); Finish → `save_config({interval_minutes})`, `install_schedule`, `set_autostart`, `sync_now`, close.
- On AppImage, `ensure_appimage_copy` runs before step 7 and at every launch.

- [ ] **Step 1:** Implement. **Step 2:** `npm --prefix app/ui run check` and `cargo test -p vaire-menubar` PASS.
- [ ] **Step 3: Manual run** on this Mac with a throwaway config path (`VAIRE_MENUBAR_CONFIG=<scratch>/config.toml`, an override honoured only in debug builds) and a plain temp notes folder. Turn Granola, Gemini and Yogurt off and press no sign-in button: the keychain is shared with the real install, so a sign-in here would replace the real tokens. Walk steps 1–7; at step 7 the written file must load with `vaire doctor --config <scratch>/config.toml`, and a failing check must link back to its step. Do not press Finish (it would replace the real schedule).
- [ ] **Step 4:** Commit `feat(app): first-run setup`.

### Task 14: Settings, schedule adoption, uninstall, start at login

**Files:** `app/ui/src/windows/Settings.svelte` (sections per spec "Settings"), `app/src/lib.rs` (launch-time schedule check).

- Sections `you`, `notes`, `calendar`, `sources`, `google`, `actions`, `schedule`, `advanced`; `open_window("settings", section)` scrolls to it.
- Save → `save_config`; the config error string shows inline.
- Sources and sign-ins: each enabled source shows its status from `last_run.per_source` (`ok`, `no notes`, `unavailable`, `not installed`, or `not synced yet`) and a `Sign in again` button for Granola and Google.
- Schedule: interval, start at login, last run (from status), next run (last finished + interval, labelled "about"), and `Stop syncing and remove the schedule` (confirm dialog: "Vairë will stop writing notes until you turn the schedule back on.") → `remove_schedule`.
- Advanced: Open config file, Open logs folder (`vaire::logging::log_dir()`), app version.
- At launch, after setup is known complete: if `status.schedule.program` canonicalizes differently from `sidecar_path(..)` and `prefs` hasn't recorded a decline for that program, show the dialog text from the spec ("Vairë is syncing with a different copy of the program. Use this app's copy from now on?") with Yes → `adopt_schedule`, No → `decline_schedule_prompt`. The mismatch feeds `menu_model(.., schedule_mismatch, ..)`.

- [ ] **Step 1: Failing Rust test:** `schedule_mismatch_compares_canonical_paths` (a symlink to the sidecar counts as the same; `~/.cargo/bin/vaire` differs; no schedule → no mismatch) for `pub fn schedule_mismatch(installed: Option<&Path>, sidecar: &Path) -> bool`.
- [ ] **Step 2–3:** Implement; tests and `check` PASS.
- [ ] **Step 4: Manual** on this Mac: Settings shows this Mac's config; changing the interval to 30 and back to 60 rewrites the LaunchAgent each time (`plutil -p ~/Library/LaunchAgents/com.ignotietquasiocculti.vaire.plist` shows `StartInterval` 1800 then 3600). Do not press "Stop syncing" on this Mac. In `cargo tauri dev` the sidecar is `target/debug/vaire`, so the different-copy prompt appears: answer No (then delete `<state dir>/menubar.json` afterwards).
- [ ] **Step 5:** Commit `feat(app): settings, schedule adoption and removal`.

### Task 15: macOS packaging and release

**Files:** Rewrite `scripts/build-macos-app.sh` to build the universal CLI, stage it (`stage-sidecar.sh universal-apple-darwin`), run `cargo tauri build --target universal-apple-darwin --bundles app`, then sign exactly as `docs/superpowers/notes/2026-12-04-macos-layout.md` records (sidecar first with `--identifier com.ignotietquasiocculti.vaire`, then the bundle; hardened runtime, timestamp, `macos/entitlements.plist`); keep the ad-hoc path when `VAIRE_SIGN_ID` is unset. Keep `package-macos-dmg.sh` (notarize, staple, `spctl`) pointed at the new app. Delete `macos/Info.plist` only if Tauri now generates every key it had (`LSUIElement`, `NSCalendarsFullAccessUsageDescription`, display name `Vairë`); otherwise keep it as Tauri's `bundle.macOS.infoPlist` merge file. Modify `build.yml`'s macOS job: `actions/setup-node` (Node 24, npm cache on `app/ui/package-lock.json`), `npm ci --prefix app/ui`, `cargo install tauri-cli --locked --version "^2"` (cached); smoke test both architectures of `Contents/MacOS/vaire` and that `Contents/MacOS/vaire-menubar` exists. The throwaway keychain, G2 import and "a release must be signed and notarized" checks stay unchanged.

- [ ] **Step 1:** Local unsigned build: `scripts/build-macos-app.sh` → `codesign --verify --strict` passes; `lipo -info Contents/MacOS/vaire` shows both arches.
- [ ] **Step 2:** `codesign -dv` on the sidecar shows `Identifier=com.ignotietquasiocculti.vaire`.
- [ ] **Step 3:** Commit `feat: build Vaire.app with the menu-bar app` and push; CI on the PR must pass. A signed build is verified on the first release (or a `workflow_dispatch` of build.yml if Kevin wants it earlier).

### Task 16: Windows and Linux installers, CI, versioning

**Files:** `build.yml` (new matrix entries or steps: Windows `cargo tauri build --bundles msi` after staging `x86_64-pc-windows-msvc`; Linux x86_64 `--bundles deb,appimage` after staging `x86_64-unknown-linux-gnu`; aarch64 Linux unchanged CLI-only; Linux deps `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev` installed with the same flock + `DPkg::Lock::Timeout=600` pattern as the cross toolchain; installers uploaded beside the existing archives, named `Vaire-<version>-x64.msi`, `vaire_<version>_amd64.deb`, `Vaire-<version>-x86_64.AppImage`), `ci.yml` (new job `app` on ubuntu/macos/windows: setup-node, `npm ci`, `npm --prefix app/ui run check`, `npm --prefix app/ui run build`, `cargo test -p vaire-menubar --locked`; Linux installs the three packages), `release-please-config.json` (`extra-files` entry from the Rulings), `.deb` desktop entry via `bundle.linux.deb` defaults.

- [ ] **Step 1:** Confirm with `npx release-please release-pr --dry-run --token "$(gh auth token)" --repo-url magia-practica/vaire` (or by reading the config schema if the dry run needs write access) that the next release PR would bump `app/Cargo.toml` too. Record the result in the report.
- [ ] **Step 2:** Push; the PR's CI `app` job passes on all three OSes.
- [ ] **Step 3:** Commit `ci: build the msi, deb and AppImage; test the app`.

### Task 17: README

**Files:** `README.md`.

- Top half: download the installer for your system (dmg, msi, deb, AppImage), first-run setup in one paragraph per step group, the Google client guide in brief (pointing to the in-app guide), SmartScreen warning for the unsigned `.msi`, GNOME needs the AppIndicator extension, uninstall (Settings → Schedule → Stop syncing and remove the schedule, then remove the app).
- "Command line" section: today's terminal setup moved here, plus `[schedule] interval_minutes`, `vaire status`, `auth calendar`, `auth google --client-file`.
- Developer section: the `last-run.json`, `status --json` and `doctor --json` field lists (from Tasks 2 and 4) and how to build the app (`npm ci --prefix app/ui && cd app && cargo tauri dev`).
- Fictional names only. Run the 39-humanizer checker on the changed prose.

- [ ] **Step 1:** Write. **Step 2:** Every command in it runs as written on this Mac (except installers). **Step 3:** Commit `docs: README for the menu-bar app and installers`.
