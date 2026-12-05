# Vairë menu-bar app and desktop installers: design

Projects 2 and 3 from `2026-12-03-optional-git-and-api-extraction-design.md`. Project 1 (optional git, three extraction modes) has shipped, and the release pipeline already builds a notarized, stapled macOS dmg. This design covers the rest:

- **Project 2:** a menu-bar (tray) app for macOS, Windows and Linux.
- **Project 3, remainder:** a Windows `.msi` and Linux `.deb` and `.AppImage` built from the same app, next to the existing dmg.

## Why

Vairë is for anyone who downloads it, not only developers. Today setup means a terminal: `vaire init`, editing `config.toml` by hand, `vaire auth …`, `vaire doctor` and `vaire install-schedule`. After that the app runs hourly with no window, so the only way to see whether it is working is to read logs. The menu-bar app removes both problems. A person installs it, follows a setup window, and from then on can see at a glance that their notes are being written and fix things when they are not.

## Goals

- **Setup without a terminal.** A first-run window covers everything `vaire init`, `vaire auth`, `vaire doctor` and `vaire install-schedule` do today.
- **Status at a glance.** The menu shows when the last sync ran, what it did, and any problem that needs the person, in plain words.
- **Sync now**, **Open notes folder**, **Settings…** and **Run checks** in the menu.
- **Settings** for the things a person needs to change, including how often it syncs.
- **One download per platform**: Vaire dmg (macOS, universal), Vaire `.msi` (Windows x64), Vaire `.deb` and `.AppImage` (Linux x86_64).
- **People who already use the command line keep working.** The `vaire` command, `config.toml`, the keychain entries and the schedule all stay as they are. This Mac's current install upgrades by replacing Vaire.app, with no setup again.

## Non-goals

- A shared Google OAuth client. The person decided each user creates their own Google client, and setup walks them through it.
- Reading or editing meeting notes in the app. The notes folder is opened in Finder, Explorer or the file manager.
- Automatic updates. The release page is the way to update for now.
- Windows code signing. The `.msi` is unsigned, so Windows SmartScreen will warn on first run. The README says so.
- A GUI for every config key. Advanced keys (`finalize_after_hours`, `overlap_hours`, `backfill_*`, `runner`, `model`, `mcp_path`) stay in `config.toml`, which Settings can open.
- A Linux ARM build of the app. Linux aarch64 keeps the command-line tarball only.

## Anti-goals

These would make the project a failure even if everything else works:

- **A second sync engine.** If the app synced in its own process, a click and a scheduled run would run different code and drift apart.
- **Secrets in the app's web layer.** No token, password or API key is stored, logged or kept in the webview. The one exception is the API key the person types, which goes straight to the bundled `vaire` and is then dropped.
- **Keychain prompts caused by the app itself.** On macOS a second program reading Vairë's keychain items would make the prompts described in the README come back.
- **Logging meeting titles or content** anywhere, the app included (CLAUDE.md rule).

## Approaches considered

1. **One app: a Tauri menu-bar shell around the bundled `vaire` program.** *(Chosen.)* The bundle ships the GUI and the existing CLI. The scheduled job keeps running the CLI. The GUI runs the CLI for anything that syncs or touches secrets. This gives one sync path, keeps the keychain owned by one program, and on the Mac keeps one Vaire.app with the same bundle ID, so the permissions already granted carry over.
2. **Sync inside the app process.** Rejected: it creates a second sync path next to the scheduled one, and the schedule still needs the CLI.
3. **Native tray apps per platform** (Swift on macOS, others elsewhere). Rejected: three codebases for one small UI.

Tauri 2 was chosen in project 1's design and is kept.

## Architecture

### Layout

- The repository becomes a Cargo workspace. The existing `vaire` crate stays at the root, unchanged in name, with its library and `vaire` binary.
- A new crate, `app/` (Tauri 2), depends on the `vaire` library for config parsing, paths and constants, and has a small web frontend in `app/ui/` (Svelte 5 with TypeScript, built by Vite). *(My call; any light framework would do.)*
- **One version for everything.** The app crate, `tauri.conf.json` and the root crate share the version release-please bumps. How release-please updates the second crate (its `cargo-workspace` plugin or `extra-files`) is left to the builder.

### Two programs in one bundle

| Program | What it is | Who runs it |
|---|---|---|
| `vaire` | The existing CLI, shipped as a Tauri sidecar (`externalBin`) | The schedule, the GUI, people at a terminal |
| `vaire-menubar` | The Tauri GUI | The person (and login, see below) |

- **The sidecar must land at the CLI's current path,** because existing schedules point there: `Vaire.app/Contents/MacOS/vaire` on macOS. The GUI's binary needs a different name, and on case-insensitive macOS file systems `Vaire` and `vaire` collide, hence `vaire-menubar`. `CFBundleExecutable` becomes `vaire-menubar`.
- **macOS signing identity.** The sidecar keeps the code-signing identifier `com.ignotietquasiocculti.vaire` and the same Developer ID team as today's Vaire.app. Existing keychain items and the Calendar grant trust that identity, so changing it would bring the prompts back. The bundle keeps `com.ignotietquasiocculti.vaire` too: the Task 7 test passed with one identifier for both, and a separate GUI identifier was not tested (see `docs/superpowers/notes/2026-12-04-macos-layout.md`). *(My call, from the builder check, revised after Task 7.)*
- **Windows:** both executables go in the install folder (`%ProgramFiles%\Vaire\`). The GUI is a windows-subsystem binary, so it opens no console. The CLI stays a console binary.
- **Linux `.deb`:** `/usr/bin/vaire` and `/usr/bin/vaire-menubar`, plus a desktop entry.
- **Linux `.AppImage`:** the AppImage is mounted at a different path on every launch, so the schedule cannot point inside it. On setup and on every launch, the GUI copies its bundled `vaire` to `~/.local/share/vaire/bin/vaire` if that file is missing or differs, and installs the schedule against that copy. *(My call.)*

### The rule for who does what

- **The GUI runs the bundled `vaire` for anything that syncs or touches a secret:** sync, every sign-in, storing the API key, the checks, installing the schedule. On macOS this keeps the CLI as the only program that reads or writes the keychain, so no new keychain prompts appear (anti-goal above).
- **The GUI reads and writes `config.toml` itself,** using the `vaire` library to parse and validate, and `toml_edit` to write so the comments and the person's own edits survive. Config holds no secrets.
- **The GUI reads status from a file** (below), not by parsing logs.

### Additions to the `vaire` CLI

These are new features of the CLI, useful on their own and needed by the GUI. Each comes with tests.

1. **A last-run status file.** Every `vaire sync` writes `last-run.json` to the state directory (`sync::default_state_dir()`, outside the notes folder) atomically: start and end time, outcome (`ok`, `degraded`, `failed`, `skipped_locked`), the counts already in `RunReport`, per-source status, and the notification `Condition` keys that applied. Keys and counts only, never titles or content.
2. **`vaire doctor --json`**: one JSON object per check (`level`, `name`, `detail`), the same checks and wording as today.
3. **`vaire status --json`**: the last-run file, whether the schedule is installed and its interval, the config path and whether it loads, and the app version. It takes no lock and touches no secrets.
4. **A configurable interval.** New key `[schedule] interval_minutes`, default 60, allowed values 15, 30, 60, 120, 240. `install-schedule` uses it: launchd `StartInterval`, the systemd timer's `OnUnitActiveSec`, and Task Scheduler's repetition interval (both the XML path and the `schtasks` fallback). Today's hard-coded `INTERVAL_SECS` goes away.
5. **`vaire auth google --client-file PATH`**: validates the chosen JSON as a Google "Desktop app" client, copies it to the default client-file location with owner-only permissions, then signs in as today.
6. **Sign-in that does not need a terminal.** `vaire auth granola` and `vaire auth google` must finish with no TTY attached: they open the browser, print the URL on stdout as a fallback, and exit 0 on success or non-zero with a one-line reason. If they already work this way, nothing changes. `vaire auth anthropic` already reads the key from stdin when stdin is not a terminal.

### Menu

```
 ● Vairë                         (icon: normal / syncing / warning dot)
 ─────────────────────────────
 Last sync 10:03 · 34 updated
 ⚠ Google sign-in has expired      ← one line per condition, click = fix
 ─────────────────────────────
 Sync now                          (Syncing… while running; disabled then)
 Open notes folder
 Settings…
 Run checks…
 ─────────────────────────────
 Quit Vairë menu
```

- The status lines come from `last-run.json`, re-read when it changes and at least every 30 seconds.
- Condition lines reuse the plain-language text in `notify.rs`. Clicking one opens the Settings section that fixes it, for example the Google sign-in.
- **Sync now** runs `vaire sync` in the background. If a scheduled run holds the lock, the menu says "Already syncing" and waits for that run's result.
- **Quit** closes the menu-bar app only. The schedule keeps syncing, and the menu item's wording says so.
- **Run checks…** opens a window that shows `vaire doctor --json` results as a list with ok, warning and failing marks.

### First-run setup

Setup opens when the app starts and no loadable `config.toml` exists. Each step can go back. Nothing is written to disk until the step that needs it.

1. **You.** Name (prefilled on macOS from the account, as `vaire init` does) and the email addresses people invite you on.
2. **Notes folder.** A folder picker. The app shows whether it is a git repository with a remote ("each sync will also be committed and pushed") or a plain folder.
3. **Calendar.** On macOS the default is the Calendar app (`provider = "eventkit"`) and the permission prompt appears here. Anywhere, it can be Google.
4. **Sources.** Granola (Sign in button), Gemini notes (needs Google), Yogurt (shown only if installed; detected the way `doctor` does) and Claude Meetings (advanced, git with a remote only).
5. **Google** (only if step 3 or 4 needs it). A guided page that walks through creating your own Google client, with numbered steps, links to the exact Google Cloud console pages and a "Choose the downloaded file…" button, then "Sign in with Google". The steps cover: create a project, enable the Google Drive API and Google Calendar API, set up the consent screen as External and add yourself, create an OAuth client of type "Desktop app", and download its JSON. **The builder must check one thing against Google's current rules and write the steps to match:** whether a consent screen left in "Testing" makes refresh tokens expire after 7 days. If it does, the guide must have the person publish the app, which leaves an "unverified app" screen they click through once, so that sign-in doesn't lapse every week.
6. **Action items.** Detected: "Claude Code is installed and signed in", or not. The choices are Claude Code, an Anthropic API key (a password field, sent to `vaire auth anthropic` on stdin) or Off, the same three modes as `config.toml`.
7. **Check.** Runs `vaire doctor --json` and shows the results. Failing lines link back to the step that fixes them. The person can continue with warnings but not with failures.
8. **Schedule.** Interval (default every hour) and "Start Vairë menu at login" (on by default). Finish writes the config, installs the schedule, runs a first sync and shows the menu.

If a `config.toml` already exists, as on this Mac, setup is skipped and the app goes straight to the menu.

**A schedule that runs a different `vaire`.** People who set up from the command line may have a schedule that runs another copy, for example `~/.cargo/bin/vaire` or an older app. On launch, the GUI compares the program path in the installed schedule (reported by `vaire status --json`) with its own bundled `vaire`. If they differ, it asks once: "Vairë is syncing with a different copy of the program. Use this app's copy from now on?" Yes reinstalls the schedule against the bundled copy. No leaves it, and the menu shows a warning line until it matches. *(My call, from the builder check: moving it silently would surprise command-line users, and leaving it silently would break the status line.)*

### Settings

One window with sections: **You**, **Notes folder**, **Calendar**, **Sources and sign-ins** (each with its status and a Sign in again button), **Google client** (the same guide as setup), **Action items**, **Schedule** (interval, start at login, last and next run) and **Advanced** (Open config file, Open logs folder, the app version). Saving validates through the `vaire` library before writing. Changing the interval reinstalls the schedule.

### Uninstalling

Installers can't remove a per-user schedule: the `.deb` scripts and `.msi` actions run as root or elevated, and the schedule belongs to the user. So Settings → Schedule has **Stop syncing and remove the schedule** (it runs `vaire install-schedule --uninstall` and turns off start at login), and the README's uninstall steps say to use it first. *(My call, from the builder check.)*

### Start at login

The GUI starts at login (Tauri autostart plugin: a LaunchAgent on macOS, the registry Run key on Windows, an XDG autostart entry on Linux). This is separate from the sync schedule, which keeps working whether or not the menu is running.

### Linux trays

The tray uses AppIndicator (`libayatana-appindicator3`). Stock GNOME shows no tray icons without the AppIndicator extension. When no tray is available, the app opens its status window on launch instead of failing silently. The README says that GNOME users need the extension for the menu.

## Packaging and release (project 3)

- `build.yml` gains a Tauri bundle step per platform. The self-hosted Linux and Windows machines and the Mac keep doing the builds, and Node is installed with `actions/setup-node` for the frontend.
- **macOS:** the signed Vaire.app (GUI plus `vaire` sidecar, both signed with the hardened runtime and `macos/entitlements.plist`) inside a dmg. Both the app and the dmg are notarized and stapled, and `spctl` must accept them as today. The builder decides whether Tauri's own signing and notarization or the existing `scripts/build-macos-app.sh` and `package-macos-dmg.sh` do this. Either way the throwaway keychain, the G2 intermediate import, and the "a release must be signed and notarized" checks stay.
- **Windows:** the Tauri `.msi` (WiX), x64.
- **Linux:** the Tauri `.deb` and `.AppImage`, x86_64. The self-hosted box needs `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev` and `librsvg2-dev`. Install them the way the aarch64 cross toolchain is installed now.
- The existing command-line archives (Linux x86_64 and aarch64 tar.gz, Windows zip) are kept for people who want only the CLI.
- **CI** (`ci.yml`) builds the app crate and runs its Rust tests on all three OSes, including GitHub-hosted runners for pull requests, which need the same Linux packages. Frontend type checks run in CI too.
- The README's top half is rewritten around downloading and running the installer. The terminal setup moves to a "Command line" section.

## Risks to check early

The builder should prove these first, with throwaway spikes if needed, because a wrong answer changes the design:

1. **macOS Calendar permission for the sidecar.** Once the bundle's main executable is `vaire-menubar`, does `vaire` run by launchd from inside the bundle still get Calendar access through the bundle's grant, as it does today? Try the fallbacks in this order and stop at the first that works *(my call)*:
   1. The layout above, with the sidecar signed with identifier `com.ignotietquasiocculti.vaire` and the entitlements.
   2. Keep `vaire` as `CFBundleExecutable`. With no arguments and no terminal (a launch from Finder or login), it starts `vaire-menubar` and exits. The GUI binary sits next to it in `Contents/MacOS`.
   3. Put the GUI in a nested helper app (`Contents/Helpers/Vaire Menu.app`) with its own bundle ID, leaving Vaire.app exactly as it is today.

   In every case the program that reads the calendar on a schedule must be the one that asks for Calendar permission in setup step 3, and this Mac's existing grant and keychain items must keep working.
2. **Keychain ownership.** Confirm that items written by the bundled `vaire` are read by the scheduled `vaire` without prompts, and that the GUI never touches them.
3. **Tauri sidecar naming on macOS.** Confirm the bundled CLI ends up at exactly `Contents/MacOS/vaire`, with the target-triple suffix stripped.

## Left to the builder

- Frontend structure, styling and icons (keep it small and native-looking, with light and dark themes).
- How release-please bumps the second crate's version.
- Tauri signing versus the existing macOS scripts (constraints above).
- How the GUI watches `last-run.json` (file watcher or polling).
- Exact JSON field names for the new `--json` outputs, documented in the README's developer section.
