# Vairë

Vairë gathers the notes from your meetings and writes one tidy file per meeting into a folder of notes. If you like, you can keep that folder in git. It reads from Granola, from the "Notes by Gemini" documents Google Meet saves to your Drive, and from Claude Meetings, then matches each one to the meeting on your calendar. At the top of every file it lists the action items, decisions and deadlines it found.

It works on macOS, Windows and Linux. It runs in the background once an hour and has no window. You set it up once from a terminal, and after that the files appear on their own.

## Before you start

You need:

- A folder for your notes. It can be an ordinary folder. If you make it a git repository with somewhere to push to, such as a private GitHub repository, Vairë also saves each run there, which gives you history and a backup. [Keeping your notes in a private GitHub repository](#keeping-your-notes-in-a-private-github-repository-optional) shows how.
- A way to pick out action items and decisions. This is optional. The Claude Code command-line tool (`claude`), signed in, is the default. You can use an Anthropic API key instead, or turn extraction off and get the notes without the action items. See [Using an Anthropic API key instead of Claude Code](#using-an-anthropic-api-key-instead-of-claude-code).
- The `vaire` program itself. On macOS, Vaire.app goes in your Applications folder, and the program is inside it, at `/Applications/Vaire.app/Contents/MacOS/vaire`. On Windows and Linux there are no ready-made downloads yet, so you install it with the steps in [Installing on Windows](#installing-on-windows) or [Installing on Linux](#installing-on-linux). Installers will be on the Releases page later.

Every command below goes in a terminal: the Terminal app on macOS, PowerShell on Windows, or your usual terminal on Linux. Paste one line at a time and press Return.

In the commands, `vaire` stands for the full path to the program. On macOS that is `/Applications/Vaire.app/Contents/MacOS/vaire`. On Windows and Linux the install steps put it in Cargo's `bin` folder, which is already on your PATH, so plain `vaire` works.

## Installing on Windows

These steps build Vairë on your own computer. They take a while the first time, because Rust compiles the program for you.

1. Download `rustup-init.exe` from [rustup.rs](https://rustup.rs) and run it. Accept the defaults. If it offers to install the Visual Studio C++ build tools, say yes. If it doesn't, first install "Build Tools for Visual Studio" from Microsoft and tick the "Desktop development with C++" workload.
2. Open a new PowerShell window, so that it picks up the change rustup made.
3. Install Vairë.

   ```powershell
   cargo install --git https://github.com/magia-practica/vaire --locked
   ```

4. Check that it worked.

   ```powershell
   vaire --version
   ```

   It prints a line such as `vaire 0.1.0`.

The program is now at `%USERPROFILE%\.cargo\bin\vaire.exe`. The schedule runs it from there. Carry on with [Setting it up](#setting-it-up) below.

To update later, run the same `cargo install` line again with `--force` on the end, then run `vaire install-schedule` so the schedule points at the new copy.

```powershell
cargo install --git https://github.com/magia-practica/vaire --locked --force
vaire install-schedule
```

## Installing on Linux

These steps build Vairë on your own computer. They take a while the first time, because Rust compiles the program for you.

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
   cargo install --git https://github.com/magia-practica/vaire --locked
   ```

4. Check that it worked.

   ```bash
   vaire --version
   ```

The program is now at `~/.cargo/bin/vaire`, and the schedule runs it from there. Carry on with [Setting it up](#setting-it-up) below.

Vairë keeps your Granola and Google sign-ins, and your Anthropic API key if you use one, in your desktop's keyring, which means GNOME Keyring or KWallet, through the Secret Service. A machine with no desktop and no keyring, such as a headless server, can't store them, so the sign-in steps won't work there.

To update later, run the same `cargo install` line again with `--force` on the end, then run `vaire install-schedule` so the schedule points at the new copy.

```bash
cargo install --git https://github.com/magia-practica/vaire --locked --force
vaire install-schedule
```

## Setting it up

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
   vaire auth google
   ```

   Each one opens your browser so you can sign in. Vairë only ever reads from these services and never changes anything in them.

3. **Check that everything works.**

   ```bash
   vaire doctor
   ```

   You get one line per check. Fix anything marked as failing before moving on. On macOS this step may ask for permission to see your calendar. Say yes.

4. **Turn on the hourly schedule.**

   ```bash
   vaire install-schedule
   ```

   This uses the scheduler built into your system: launchd on macOS, Task Scheduler on Windows, and a systemd timer on Linux. From now on Vairë runs about once an hour. If the computer was asleep or off when a run was due, it runs once soon after it wakes up.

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

## Working with the schedule

These work the same everywhere:

- **Stop the schedule** with `vaire install-schedule --uninstall`. Your notes stay where they are. Run `vaire install-schedule` again whenever you want it back.
- **After installing a new version** of Vairë, run `vaire install-schedule` again so the schedule points at the new copy.

Vairë has no setting yet for how often it runs, so it is always hourly when you install the schedule. You can change the timing by hand with the steps for your system below. Running `install-schedule` again puts it back to hourly, so you'll need to repeat the change after each new version.

### macOS

**Run it now** instead of waiting for the next hour:

```bash
launchctl kickstart gui/$(id -u)/com.ignotietquasiocculti.vaire
```

It runs only while you are logged in.

**Change how often it runs.** The schedule lives in a small file at `~/Library/LaunchAgents/com.ignotietquasiocculti.vaire.plist`. In that file, find these two lines:

```xml
<key>StartInterval</key>
<integer>3600</integer>
```

The number is the gap between runs in seconds: 3600 is one hour, 7200 is two hours, 1800 is half an hour. Change the number and save the file. Then reload the schedule with these two commands:

```bash
launchctl bootout gui/$(id -u)/com.ignotietquasiocculti.vaire
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.ignotietquasiocculti.vaire.plist
```

**See what happened** in the logs at `~/Library/Logs/vaire`.

### Windows

**Run it now:**

```powershell
schtasks /Run /TN vaire
```

It runs only while you are signed in.

**Change how often it runs.** Open the Task Scheduler app from the Start menu and click "Task Scheduler Library" on the left. Double-click the task named `vaire`, go to the Triggers tab and click Edit. Pick a different time in "Repeat task every", then click OK twice.

**See what happened** in the logs at `%LOCALAPPDATA%\vaire\logs`.

### Linux

**Run it now:**

```bash
systemctl --user start vaire.service
```

**Change how often it runs.** The timing lives in `~/.config/systemd/user/vaire.timer`, on the line `OnCalendar=hourly`. Change it to, for example, `OnCalendar=*:0/30` for every half hour or `OnCalendar=0/2:00` for every two hours. Then reload with these two commands:

```bash
systemctl --user daemon-reload
systemctl --user restart vaire.timer
```

**Keep it running when you're logged out.** By default your Linux user's timers stop when you log out. To keep Vairë running anyway, run `loginctl enable-linger` once.

**See what happened** in the logs at `~/.local/share/vaire/logs`, or with `journalctl --user -u vaire.service`.

The logs only hold counts, IDs and errors, on every system, and never the contents of your meetings.

## Why does my Mac keep asking about the keychain?

This one is about macOS. Windows keeps Vairë's sign-ins in Credential Manager and Linux uses your desktop's keyring, and neither should keep asking.

Vairë keeps your Granola and Google sign-ins, and your Anthropic API key if you use one, in the macOS keychain, the same place your Mac keeps saved passwords. When a program reads from the keychain, macOS checks who the program is, and asks you before letting a stranger in. "Always Allow" tells macOS to remember that program.

To recognise a program, macOS looks at its signature, a seal the developer puts on the app. The current builds of Vaire.app are signed with a temporary, home-made seal instead of one issued by Apple. That kind of seal only fits the exact build it was made for, so each new version of Vaire.app looks to macOS like a different program, even though it has the same name, and macOS asks again. A copy of `vaire` built somewhere other than your Applications folder also counts as a different program.

So in practice:

- After you install a new version, expect a keychain prompt or two. Enter your Mac password and choose "Always Allow".
- Between updates, "Always Allow" should stick, and the hourly runs should go through without asking.
- If you click "Deny", or the prompt pops up while you're away, that run can't sign in. It will try again an hour later.

This goes away once Vaire.app is signed with an Apple Developer ID. macOS then recognises the app by its developer rather than by its exact build, so your answer carries over from one version to the next. The signed version will also be downloadable as a `.dmg` from the Releases page without macOS warning that it comes from an unidentified developer.

## For developers

```bash
cargo build
cargo test
scripts/build-macos-app.sh   # macOS: builds and signs target/Vaire.app
scripts/package-macos-dmg.sh # macOS: wraps it in target/Vaire-<version>.dmg
```

See [`CLAUDE.md`](CLAUDE.md) for the module layout and rules.

Claude Meetings content is exported by an hourly cloud scheduled task that follows [`cloud/claude-meetings.md`](cloud/claude-meetings.md).

### Releases

Releases work the way they do in nodimargo, using [release-please](https://github.com/googleapis/release-please).

1. Write commit messages (or squash-merge pull request titles) as [conventional commits](https://www.conventionalcommits.org/). `fix: ...` makes a patch release and `feat: ...` a minor one. While the version is below 1.0, a breaking change (`feat!: ...`) also makes a minor release. Other prefixes such as `docs:`, `chore:` and `ci:` don't trigger a release on their own.
2. Each merge to `main` updates an open pull request named `chore(main): release X.Y.Z`. It bumps the version in `Cargo.toml` and `Cargo.lock` and adds the changes to `CHANGELOG.md`.
3. Merging that pull request creates the `vX.Y.Z` tag and GitHub release. `build.yml` then builds every platform on the self-hosted runners and attaches the files, each with a `.sha256` file:
   - a signed, notarized and stapled `Vaire-vX.Y.Z.dmg` for macOS (Apple silicon and Intel in one)
   - a `.zip` for Windows
   - `.tar.gz` files for Linux on x86_64 and ARM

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
