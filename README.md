# Vairë

Vairë gathers the notes from your meetings and writes one tidy file per meeting into a folder of notes. If you like, you can keep that folder in git. It reads from Granola, from the "Notes by Gemini" documents Google Meet saves to your Drive, and from Claude Meetings, then matches each one to the meeting on your calendar. At the top of every file it lists the action items, decisions and deadlines it found.

It works on macOS, Windows and Linux. A small menu-bar app sets it up and shows the state of the last sync. A schedule built into your system runs the sync in the background, once an hour by default, whether or not the menu-bar app is open. You can also skip the app and use the [command line](#command-line).

New to Vairë? [What is Vairë?](https://magia-practica.github.io/vaire/) explains what it does and what a meeting file looks like, in a few minutes. The same text is in [docs/what-is-vaire.md](docs/what-is-vaire.md).

## Install

Download the installer for your system from the [Releases page](https://github.com/magia-practica/vaire/releases). Each file has a `.sha256` file beside it.

| System | File | Install |
| --- | --- | --- |
| macOS (Apple silicon and Intel) | `Vaire-v<version>.dmg` | Open the disk image and drag Vaire to Applications. The app is signed and notarized. |
| Windows (64-bit) | `Vaire-<version>-x64.msi` | Double-click it. |
| Debian and Ubuntu (64-bit) | `vaire_<version>_amd64.deb` | `sudo apt install ./vaire_<version>_amd64.deb` |
| Other Linux (64-bit) | `Vaire-<version>-x86_64.AppImage` | `chmod +x Vaire-<version>-x86_64.AppImage`, then run it. |

Notes for each system:

- **Windows.** The `.msi` is not signed, so Windows SmartScreen shows "Windows protected your PC" the first time. Choose "More info", then "Run anyway". It installs to `C:\Program Files\Vaire`.
- **Linux, GNOME.** The menu-bar icon uses AppIndicator. Stock GNOME shows no such icons until you install and enable the "AppIndicator and KStatusNotifierItem Support" extension. Without a tray, Vairë opens its status window when it starts instead. The window shows the same status line and buttons as the menu. Other desktops with a tray, such as KDE, need nothing extra.
- **Linux, AppImage.** The schedule can't run a program inside an AppImage, because its files are only available while it runs. On each start the app copies its `vaire` program to `~/.local/share/vaire/bin/vaire`, and the schedule runs that copy.
- **Linux, sign-ins.** Vairë keeps your sign-ins in your desktop's keyring (GNOME Keyring or KWallet, through the Secret Service). A machine with no desktop and no keyring can't store them.

You also need a folder for your notes. It can be an ordinary folder. If it is a git repository with somewhere to push to, such as a private GitHub repository, Vairë also saves each run there. See [Keeping your notes in a private GitHub repository](#keeping-your-notes-in-a-private-github-repository-optional).

## First run

Open Vairë. On the first run, when there is no settings file yet, a setup window opens. Each step has a Back button, and nothing is written to disk until the step that needs it.

1. **You, Notes folder.** Enter your name and the email addresses people invite you on (at least one). On macOS the name is filled in from your account. Then choose the notes folder. The window tells you whether it is a plain folder, a git repository with no remote (each sync is committed), or a git repository with a remote (each sync is committed and pushed).
2. **Calendar, Sources.** On macOS you can read the Calendar app, and the permission prompt appears on this step. Anywhere, you can use Google Calendar. Then pick your sources: Granola (with a "Sign in to Granola" button), Gemini notes (needs Google), Yogurt (shown only if it is installed) and, under Advanced, Claude Meetings (only for a notes folder that is a git repository with a remote). Vairë only reads from these services and never changes anything in them.
3. **Google.** This step appears only if you chose Google Calendar or Gemini notes. See [Google client](#google-client) below.
4. **Action items.** The window says whether Claude Code is installed and signed in. Choose Claude Code, an Anthropic API key, or Off. A key you paste goes straight to the credential store and is not kept in the window. See [Using an Anthropic API key instead of Claude Code](#using-an-anthropic-api-key-instead-of-claude-code).
5. **Check.** Vairë runs its checks and lists them with a mark for each: ok, warning or failing. A failing line has a Fix button that takes you back to the step that repairs it. You can continue with warnings but not with failures.
6. **Schedule.** Choose how often to sync (every 15 minutes, 30 minutes, hour, 2 hours or 4 hours, with hourly the default) and whether the menu-bar app starts when you log in (on by default). Finish writes the settings file, installs the schedule and runs a first sync.

If a settings file already exists, for example from the command line, setup is skipped and the app goes straight to the menu.

### Google client

Google makes each person create their own free client to read their own Drive and Calendar. The Google step (and the Google client section of Settings) walks through it, with links to the exact pages in the Google Cloud console. It takes about five minutes.

1. Create a Google Cloud project (any name).
2. Enable the Google Drive API and the Google Calendar API.
3. Set up the OAuth consent screen with user type External, and add your own Google account as a test user.
4. Under Audience, choose **Publish app**. While an app stays in Testing, Google expires its sign-in after 7 days, so Vairë would ask you to sign in again every week. Published, it stays signed in. You are the only user, so no Google review is needed.
5. On the Credentials page, create an OAuth client ID of type **Desktop app** and download its JSON file.
6. In Vairë, choose "Choose the downloaded file…", then "Sign in with Google". Google shows an "unverified app" screen, because the app is yours alone. Choose Advanced, then Go to (your app name). You only do this once.

### The menu

The menu-bar icon shows the status of the last sync, one line for each thing that needs your attention (click it to open the Settings section that fixes it), and these items:

- **Sync now** starts a sync in the background. If a scheduled run is already going, the menu says "Already syncing" and shows that run's result when it ends.
- **Open notes folder**
- **Settings…** edits everything setup asked, shows each source's last result with a "Sign in again" button, shows the last and next run, and has Open config file and Open logs folder buttons. Changing the interval reinstalls the schedule. Settings keeps the comments and unknown keys in a settings file you edited by hand.
- **Run checks…** shows the same checks as `vaire doctor`.
- **Quit Vairë menu** closes only the menu-bar app. The schedule keeps syncing.

If the schedule runs a different copy of `vaire` than the app's own (for example one you installed with `cargo install`), the app asks once whether to use its copy from now on. If you say no, the menu shows a warning line until they match.

### Uninstall

1. Open Settings, go to Schedule and choose **Stop syncing and remove the schedule**. This removes the schedule and turns off start at login. An installer can't remove them for you, because they belong to your user account.
2. Remove the app. On macOS, drag Vaire from Applications to the Trash. On Windows, use Settings, Apps, Installed apps. On Debian and Ubuntu, run `sudo apt remove vaire`. For an AppImage, delete the file, and delete `~/.local/share/vaire/bin`.

Your notes folder and your settings file stay where they are. To remove the sign-ins too, delete the `vaire` entries from the macOS keychain, Windows Credential Manager or your Linux keyring.

## Command line

Everything the app does is also available from a terminal. This is the way to run Vairë without the menu-bar app, or on a machine with no desktop session.

In the commands, `vaire` stands for the full path to the program. On macOS that is `/Applications/Vaire.app/Contents/MacOS/vaire`. On Windows, after the `.msi`, it is `C:\Program Files\Vaire\vaire.exe`. After the `.deb`, it is `/usr/bin/vaire`. If you built it from source (below), Cargo put it on your PATH, so plain `vaire` works. Paste one line at a time into the Terminal app on macOS, PowerShell on Windows, or your usual terminal on Linux.

### Building from source

If you don't want an installer, these steps build the command-line program on your own computer. They take a while the first time, because Rust compiles it for you. This installs only `vaire`, without the menu-bar app.

#### Windows

1. Download `rustup-init.exe` from [rustup.rs](https://rustup.rs) and run it. Accept the defaults. If it offers to install the Visual Studio C++ build tools, say yes. If it doesn't, first install "Build Tools for Visual Studio" from Microsoft and tick the "Desktop development with C++" workload.
2. Open a new PowerShell window, so that it picks up the change rustup made.
3. Install Vairë.

   ```powershell
   cargo install --git https://github.com/magia-practica/vaire --locked vaire
   ```

4. Check that it worked.

   ```powershell
   vaire --version
   ```

   It prints a line such as `vaire 0.1.0`.

The program is now at `%USERPROFILE%\.cargo\bin\vaire.exe`. The schedule runs it from there.

To update later, run the same `cargo install` line again with `--force` added, then run `vaire install-schedule` so the schedule points at the new copy.

```powershell
cargo install --git https://github.com/magia-practica/vaire --locked --force vaire
vaire install-schedule
```

#### Linux

1. Install a C compiler and curl. On Debian and Ubuntu that is:

   ```bash
   sudo apt install build-essential curl
   ```

   On Fedora it is:

   ```bash
   sudo dnf install gcc make curl
   ```

2. Install Rust with the one-line command from [rustup.rs](https://rustup.rs). Accept the defaults, then open a new terminal.

   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

3. Install Vairë.

   ```bash
   cargo install --git https://github.com/magia-practica/vaire --locked vaire
   ```

4. Check that it worked.

   ```bash
   vaire --version
   ```

The program is now at `~/.cargo/bin/vaire`, and the schedule runs it from there.

To update later, run the same `cargo install` line again with `--force` added, then run `vaire install-schedule` so the schedule points at the new copy.

```bash
cargo install --git https://github.com/magia-practica/vaire --locked --force vaire
vaire install-schedule
```

### Setting it up

1. **Create the settings file.**

   ```bash
   vaire init
   ```

   This writes a settings file. On macOS and Linux it is `~/.config/vaire/config.toml` (the `~` means your home folder). On Windows it is `%APPDATA%\vaire\config.toml`. Open it in any text editor and fill in three things:

   - `owner_name`: your name as it appears on calendar invites. On macOS Vairë fills this in from your account, so check that it's right.
   - `owner_emails`: every email address people invite you on, for example `["you@example.com", "you@work.example"]`.
   - `notes_repo_path`: where your notes folder lives, for example `"~/Documents/notes"`.

   Each setting has a short comment above it explaining what it does. Leave the rest alone unless you want to change something. One example is the calendar: `provider = "google"` works everywhere, while `"eventkit"` reads the macOS Calendar app and works only from Vaire.app on a Mac.

2. **Sign in to your sources.**

   ```bash
   vaire auth granola
   vaire auth google --client-file ~/Downloads/client_secret_example.json
   ```

   Each one opens your browser so you can sign in. `--client-file` takes the JSON file from the [Google client](#google-client) steps and copies it to `google-client.json` next to the settings file, so you pass it once. Later `vaire auth google` runs reuse it. On macOS with `provider = "eventkit"`, also run `vaire auth calendar`. It asks for permission to read the Calendar app and exits with 0 if you allow it and 1 if not. On Windows and Linux it prints that it isn't needed. Vairë only ever reads from these services and never changes anything in them.

3. **Check that everything works.**

   ```bash
   vaire doctor
   ```

   You get one line per check. Fix anything marked as failing before moving on.

4. **Turn on the schedule.**

   ```bash
   vaire install-schedule
   ```

   This uses the scheduler built into your system: launchd on macOS, Task Scheduler on Windows, and a systemd timer on Linux. If the computer was asleep or off when a run was due, it runs once soon after it wakes up.

### Working with the schedule

How often it runs comes from `[schedule]` in the settings file:

```toml
[schedule]
interval_minutes = 60
```

The allowed values are 15, 30, 60, 120 and 240. The default is 60. Any other value is a settings error. After you change it by hand, run `vaire install-schedule` again so the system schedule picks it up. (Changing it in the app's Settings does that for you.)

- **See the state of things** with `vaire status`. It prints the settings file, the last sync's time and outcome, whether a sync is running now, and the installed schedule with the program it runs. Add `--json` for machines, described in [Status files and JSON output](#status-files-and-json-output).
- **Stop the schedule** with `vaire install-schedule --uninstall`. Your notes stay where they are. Run `vaire install-schedule` again whenever you want it back.
- **After installing a new version** of Vairë from the command line, run `vaire install-schedule` again so the schedule points at the new copy.

#### macOS

**Run it now** instead of waiting for the next run:

```bash
launchctl kickstart gui/$(id -u)/com.ignotietquasiocculti.vaire
```

It runs only while you are logged in.

**See what happened** in the logs at `~/Library/Logs/vaire`.

#### Windows

**Run it now:**

```powershell
schtasks /Run /TN vaire
```

It runs only while you are signed in.

**See what happened** in the logs at `%LOCALAPPDATA%\vaire\logs`.

#### Linux

**Run it now:**

```bash
systemctl --user start vaire.service
```

**Keep it running when you're logged out.** By default your Linux user's timers stop when you log out. To keep Vairë running anyway, run `loginctl enable-linger` once.

**See what happened** in the logs at `~/.local/share/vaire/logs`, or with `journalctl --user -u vaire.service`.

The logs only hold counts, IDs and errors, on every system, and never the contents of your meetings.

## Keeping your notes in a private GitHub repository (optional)

Vairë works fine with an ordinary folder. A private GitHub repository adds two things. You get a history of every change to your notes, and a copy that lives off your computer, so a lost laptop doesn't take your notes with it.

On macOS and Windows the easiest way needs no terminal. (GitHub Desktop isn't available for Linux; there, use the `gh` command below or `git clone`.)

1. Install [GitHub Desktop](https://desktop.github.com) and sign in with your GitHub account.
2. Choose File, then New repository. Give it a name such as `notes`, pick where it should live on your computer, and click Create repository.
3. Click Publish repository. Tick "Keep this code private" and publish.
4. In the settings file, set `notes_repo_path` to that folder, for example `"~/Documents/GitHub/notes"`.

If you already use the GitHub command-line tool (`gh`), one command does the same job. Run it in the folder where you want the repository to live.

```bash
gh repo create notes --private --clone
```

After that, Vairë commits and pushes after each run. `vaire doctor` tells you whether it found a remote to push to. A repository with no remote still works, but it only commits on your computer and gives you no backup.

Claude Meetings needs this setup. Its notes reach Vairë through the notes folder, so the folder has to be a git repository with a remote. That is why `[sources.claude_meetings]` is switched off (`enabled = false`) in a new settings file. Turn it on only once the notes folder is a repository with a remote, and you have set up the cloud exporter in [`cloud/claude-meetings.md`](cloud/claude-meetings.md).

## Using an Anthropic API key instead of Claude Code

By default Vairë runs the `claude` command to pick out action items, decisions and deadlines. If you don't have Claude Code, you can give Vairë an Anthropic API key instead.

1. Go to [console.anthropic.com](https://console.anthropic.com), open API keys and create a key. Use of the key is billed to that Anthropic account, per use, so keep an eye on the account's usage page.
2. In a terminal, run:

   ```bash
   vaire auth anthropic
   ```

   Paste the key when it asks and press Return. Nothing shows on screen as you paste, which is normal. Vairë keeps the key in your system's credential store, the same place as your other sign-ins.
3. In the settings file, set the mode under `[extraction]`:

   ```toml
   [extraction]
   mode = "api"
   ```

4. Run `vaire doctor`. It should report that an Anthropic API key is stored.

Never paste the key into the settings file. It belongs only in the credential store, and it looks like `sk-ant-...`. To take the key out again, run `vaire auth anthropic --remove`.

You can also set `mode = "off"` to turn extraction off. Your notes are still written, but without the action items, decisions and deadlines, and `vaire doctor` warns you about it each time you run it.

## Why does my Mac keep asking about the keychain?

This one is about macOS. Windows keeps Vairë's sign-ins in Credential Manager and Linux uses your desktop's keyring, and neither should keep asking.

Vairë keeps your Granola and Google sign-ins, and your Anthropic API key if you use one, in the macOS keychain, the same place your Mac keeps saved passwords. When a program reads from the keychain, macOS checks who the program is, and asks you before letting a stranger in. "Always Allow" tells macOS to remember that program.

To recognise a program, macOS looks at its signature, a seal the developer puts on the app. The `.dmg` on the Releases page is signed with an Apple Developer ID, so macOS recognises Vaire.app by its developer, and your answer carries over from one version to the next. You should see the prompt once, and "Always Allow" sticks. A copy of `vaire` built somewhere other than your Applications folder, or a Vaire.app you built yourself without a signing certificate, has a different seal and counts as a different program.

If you do see the prompt:

- Enter your Mac password and choose "Always Allow".
- If you click "Deny", or the prompt pops up while you're away, that run can't sign in. It tries again at the next scheduled run.

## For developers

```bash
cargo build
cargo test
scripts/build-macos-app.sh   # macOS: builds and signs target/Vaire.app
scripts/package-macos-dmg.sh # macOS: wraps it in target/Vaire-<version>.dmg
```

See [`CLAUDE.md`](CLAUDE.md) for the module layout and rules.

Claude Meetings content is exported by an hourly cloud scheduled task that follows [`cloud/claude-meetings.md`](cloud/claude-meetings.md).

### Building the menu-bar app

The app is a Tauri 2 program in `app/` with a Svelte interface in `app/ui/`. You need Rust, Node.js and the Tauri command-line tool (`cargo install tauri-cli --locked`). Tauri expects the `vaire` program beside the app as a sidecar, so build and stage it first. Then build the interface and start the app.

```bash
cargo build --release -p vaire
scripts/stage-sidecar.sh "$(rustc -vV | sed -n 's/^host: //p')"
npm ci --prefix app/ui
cd app && cargo tauri dev
```

The sidecar lands at `Vaire.app/Contents/MacOS/vaire` on macOS, beside `vaire-menubar.exe` in `%ProgramFiles%\Vaire\` on Windows, and at `/usr/bin/vaire` next to `/usr/bin/vaire-menubar` from the `.deb`. The app's own binary is named `vaire-menubar` everywhere. Checks for the app are `npm --prefix app/ui run check` and, once `app/ui/dist` is built, `cargo test -p vaire-menubar`.

### Status files and JSON output

The app reads these files and commands. They hold counts, keys, source names and content-free errors only, never meeting titles or content.

**`last-run.json`** is written to the state directory by the latest real sync (a run that found another run holding the lock is not written, so it can't hide the real result). The state directory is `~/.local/state/vaire` on macOS and Linux (or `$XDG_STATE_HOME/vaire`), and `%LOCALAPPDATA%\vaire` on Windows. Fields:

| Field | Meaning |
| --- | --- |
| `started_at`, `finished_at` | RFC 3339 timestamps with an offset. |
| `outcome` | `ok`, `degraded`, `failed` or `skipped_locked`. |
| `written`, `moved`, `unchanged` | Counts of meeting files written, moved and left as they were. |
| `skipped_final`, `skipped_live_edit` | Counts of files not rewritten because they were final or being edited. |
| `errors`, `warnings` | Counts. |
| `per_source` | Map from source name to `ok`, `no_notes`, `unavailable` or `not_installed`. |
| `conditions` | Keys of the problems the menu can show: `granola_auth`, `google_auth`, `git_busy`, `git_pull`, `git_push`, `extraction_spawn`, `extraction_key`, `sync_failed`. |

Only `started_at`, `finished_at` and `outcome` are required when reading; the other fields default to zero or empty. A missing, truncated or unreadable file reads as "no run yet". A second file, `running.json`, holds `started_at` while a run holds the lock and is ignored once it is more than 2 hours old.

**`vaire status --json`** prints one JSON object and never fails; a settings file that doesn't load is reported in `config_error`.

| Field | Meaning |
| --- | --- |
| `app_version` | The program's version. |
| `config_path` | The settings file's path, or `null`. |
| `config_ok`, `config_error` | Whether the settings file loaded, and the error text if not. |
| `notes_path` | The notes folder from the settings, or `null`. |
| `last_run` | The `last-run.json` object above, or `null`. |
| `running_since` | When a run began, or `null` if none is running. |
| `schedule` | `null` if no schedule is installed. Otherwise `{ "program": <path the schedule runs>, "interval_minutes": <number, or null when the schedule has no recognizable interval> }`. |

**`vaire doctor --json`** prints one JSON object per line, one per check, not an array:

```json
{"level":"ok","name":"config","detail":"settings loaded"}
{"level":"warn","name":"extraction","detail":"extraction is off"}
{"level":"fail","name":"granola token","detail":"not signed in"}
```

`level` is `ok`, `warn` or `fail`. `name` is the check (for example `config`, `notes repo`, `granola token`, `google token`, `google client file`, `calendar`, `claude`, `anthropic api`). The `detail` text is for people and may change. `vaire doctor` exits with a failure status when any check fails.

### Releases

Releases work the way they do in nodimargo, using [release-please](https://github.com/googleapis/release-please).

1. Write commit messages (or squash-merge pull request titles) as [conventional commits](https://www.conventionalcommits.org/). `fix: ...` makes a patch release and `feat: ...` a minor one. While the version is below 1.0, a breaking change (`feat!: ...`) also makes a minor release. Other prefixes such as `docs:`, `chore:` and `ci:` don't trigger a release on their own.
2. Each merge to `main` updates an open pull request named `chore(main): release X.Y.Z`. It bumps the version in `Cargo.toml`, `app/Cargo.toml` and `Cargo.lock` and adds the changes to `CHANGELOG.md`.
3. Merging that pull request creates the `vX.Y.Z` tag and GitHub release. `build.yml` then builds every platform on the self-hosted runners and attaches the files, each with a `.sha256` file:
   - a signed, notarized and stapled `Vaire-vX.Y.Z.dmg` for macOS (Apple silicon and Intel in one)
   - a `.zip` for Windows and `.tar.gz` files for Linux on x86_64 and ARM, each holding the `vaire` command-line program and `README.md`
   - `Vaire-X.Y.Z-x64.msi` for Windows, and `vaire_X.Y.Z_amd64.deb` and `Vaire-X.Y.Z-x86_64.AppImage` for Linux x86_64, each carrying the menu-bar app and `vaire`

To check the builds, signing and notarization without releasing anything, run the `build` workflow by hand from the Actions tab. To rebuild the files of an existing release, run the `release` workflow by hand with its tag.

The signing secrets live in the repository's `release` environment: `MACOS_CERTIFICATE_P12` (a base64-encoded Developer ID Application certificate), `MACOS_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_APP_PASSWORD` (an app-specific password) and `APPLE_TEAM_ID`.

### Settings reference

- `owner_name` and `owner_emails` identify you on your calendar and in your notes. On macOS, `vaire init` pre-fills `owner_name` from the account's full name.
- `owner_display_name` (optional) is the short name used in attendance notes such as "> [!note] Rodion was not present (declined)". When it is unset or blank, the first word of `owner_name` is used.
- `notes_repo_path` is the folder for your notes. It can be a plain folder, a git repository without a remote, or a git repository with a remote. Vairë commits and pushes only when it is a repository, and pushes only when it has a remote. A folder that sits inside some other repository counts as a plain folder.
- `extraction.mode` is `"claude"` (the default, uses the `claude` command), `"api"` (uses the Anthropic API key stored by `vaire auth anthropic`) or `"off"` (no action items, decisions or deadlines). Any other value is an error.
- `sources.claude_meetings.enabled` is `false` in a new settings file. It needs a notes folder that is a git repository with a remote.
- Each note's front matter records your invitation and attendance as `owner_invited`, `owner_response` and `owner_attended`. Notes written by earlier versions used `kevin_invited`, `kevin_response` and `kevin_attended`. Those are still read, and a note gets the new keys the next time Vairë rewrites it. Notes that are already final are never rewritten, so they keep the old keys.

### Design documents

- Spec: [`docs/superpowers/specs/2026-12-02-vaire-local-app-design.md`](docs/superpowers/specs/2026-12-02-vaire-local-app-design.md)
- Plan: [`docs/superpowers/plans/2026-12-02-vaire-local-app.md`](docs/superpowers/plans/2026-12-02-vaire-local-app.md)
