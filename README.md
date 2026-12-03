# Vairë

Vairë gathers the notes from your meetings and writes one tidy file per meeting into a folder of notes that you keep in git. It reads from Granola, from the "Notes by Gemini" documents Google Meet saves to your Drive, and from Claude Meetings, then matches each one to the meeting on your calendar. At the top of every file it lists the action items, decisions and deadlines it found.

It works on macOS, Windows and Linux. It runs in the background once an hour and has no window. You set it up once from a terminal, and after that the files appear on their own.

## Before you start

You need:

- A notes folder that is a git repository with somewhere to push to, such as a private GitHub repository. Vairë saves each run there.
- The Claude Code command-line tool (`claude`), signed in. Vairë uses it to pick out action items and decisions.
- The `vaire` program itself:
  - On macOS, Vaire.app goes in your Applications folder. The program is inside it, at `/Applications/Vaire.app/Contents/MacOS/vaire`.
  - For Windows and Linux there are no ready-made downloads yet. Someone comfortable with Rust can build it with `cargo build --release`, which produces `target/release/vaire` (`vaire.exe` on Windows). Put it somewhere permanent, such as `~/.local/bin` on Linux or a folder of its own on Windows, because the schedule runs it from wherever it is when you turn the schedule on.

Every command below goes in a terminal: the Terminal app on macOS, PowerShell on Windows, or your usual terminal on Linux. Paste one line at a time and press Return.

In the commands, `vaire` stands for the full path to the program. On macOS that is `/Applications/Vaire.app/Contents/MacOS/vaire`. On Windows and Linux it is wherever you put the program, unless that folder is already on your PATH.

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

Vairë keeps your Granola and Google sign-ins in the macOS keychain, the same place your Mac keeps saved passwords. When a program reads from the keychain, macOS checks who the program is, and asks you before letting a stranger in. "Always Allow" tells macOS to remember that program.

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
```

See [`CLAUDE.md`](CLAUDE.md) for the module layout and rules.

Claude Meetings content is exported by an hourly cloud scheduled task that follows [`cloud/claude-meetings.md`](cloud/claude-meetings.md).

### Settings reference

- `owner_name` and `owner_emails` identify you on your calendar and in your notes. On macOS, `vaire init` pre-fills `owner_name` from the account's full name.
- `owner_display_name` (optional) is the short name used in attendance notes such as "> [!note] Rodion was not present (declined)". When it is unset or blank, the first word of `owner_name` is used.
- Each note's front matter records your invitation and attendance as `owner_invited`, `owner_response` and `owner_attended`. Notes written by earlier versions used `kevin_invited`, `kevin_response` and `kevin_attended`. Those are still read, and a note gets the new keys the next time Vairë rewrites it. Notes that are already final are never rewritten, so they keep the old keys.

### Design documents

- Spec: [`docs/superpowers/specs/2026-12-02-vaire-local-app-design.md`](docs/superpowers/specs/2026-12-02-vaire-local-app-design.md)
- Plan: [`docs/superpowers/plans/2026-12-02-vaire-local-app.md`](docs/superpowers/plans/2026-12-02-vaire-local-app.md)
