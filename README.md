# Vairë

Vairë gathers the notes from your meetings and writes one tidy file per meeting into a folder of notes that you keep in git. It reads from Granola, from the "Notes by Gemini" documents Google Meet saves to your Drive, and from Claude Meetings, then lines each one up with the meeting on your calendar. At the top of every file it lists the action items, decisions and deadlines it found.

It runs in the background on your Mac, once an hour, and has no window. You set it up once in Terminal, and after that the files appear on their own.

## Before you start

You need:

- A Mac. (Vairë also runs on Linux and Windows, but this guide covers the Mac.)
- A notes folder that is a git repository with somewhere to push to, such as a private GitHub repository. Vairë saves each run there.
- The Claude Code command-line tool (`claude`), signed in. Vairë uses it to pick out action items and decisions.
- Vaire.app in your Applications folder.

Every command below goes in the Terminal app. Paste one line at a time and press Return.

## Setting it up

1. **Create the settings file.**

   ```bash
   /Applications/Vaire.app/Contents/MacOS/vaire init
   ```

   This writes a settings file at `~/.config/vaire/config.toml` (the `~` means your home folder). Open it in TextEdit or any text editor and fill in three things:

   - `owner_name`: your name as it appears on calendar invites. Vairë fills this in from your Mac account, so check that it's right.
   - `owner_emails`: every email address people invite you on, for example `["you@example.com", "you@work.example"]`.
   - `notes_repo_path`: where your notes folder lives, for example `"~/Documents/notes"`.

   Each setting has a short comment above it explaining what it does. Leave the rest alone unless you want to change something.

2. **Sign in to your sources.**

   ```bash
   /Applications/Vaire.app/Contents/MacOS/vaire auth granola
   /Applications/Vaire.app/Contents/MacOS/vaire auth google
   ```

   Each one opens your browser so you can sign in. Vairë only ever reads from these services. It never changes anything in them.

3. **Check that everything works.**

   ```bash
   /Applications/Vaire.app/Contents/MacOS/vaire doctor
   ```

   You get one line per check. Fix anything marked as failing before moving on. This step may also ask for permission to see your calendar. Say yes.

4. **Turn on the hourly schedule.**

   ```bash
   /Applications/Vaire.app/Contents/MacOS/vaire install-schedule
   ```

   From now on, Vairë runs about once an hour while you are logged in. If your Mac was asleep when a run was due, it runs once soon after it wakes up. It doesn't run when you are logged out.

## Working with the schedule

**Run it right now** instead of waiting for the next hour:

```bash
launchctl kickstart gui/$(id -u)/com.ignotietquasiocculti.vaire
```

**Stop the schedule:**

```bash
/Applications/Vaire.app/Contents/MacOS/vaire install-schedule --uninstall
```

Your notes stay where they are. Run `install-schedule` again whenever you want it back.

**After installing a new version** of Vaire.app, run `install-schedule` again so the schedule points at the new copy.

**Run less (or more) often.** The schedule is hourly, and Vairë has no setting to change that yet. You can change it by hand. The schedule lives in a small file at `~/Library/LaunchAgents/com.ignotietquasiocculti.vaire.plist`. In that file, find these two lines:

```xml
<key>StartInterval</key>
<integer>3600</integer>
```

The number is the gap between runs in seconds: 3600 is one hour, 7200 is two hours, 1800 is half an hour. Change it, save the file, and reload the schedule with these two commands:

```bash
launchctl bootout gui/$(id -u)/com.ignotietquasiocculti.vaire
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.ignotietquasiocculti.vaire.plist
```

Running `install-schedule` again puts it back to hourly, so you'll need to repeat this edit after each new version.

**See what happened.** Each run is logged in `~/Library/Logs/vaire`. The logs only hold counts, IDs and errors, never the contents of your meetings.

## Why does my Mac keep asking about the keychain?

Vairë keeps your Granola and Google sign-ins in the macOS keychain, the same place your Mac keeps saved passwords. When a program reads from the keychain, macOS checks who the program is, and asks you before letting a stranger in. "Always Allow" tells macOS to remember that program.

To recognise a program, macOS looks at its signature: a seal the developer puts on the app. The current builds of Vaire.app are signed with a temporary, home-made seal instead of one issued by Apple. That kind of seal only fits the exact build it was made for, so each new version of Vaire.app looks to macOS like a different program, even though it has the same name, and macOS asks again. A copy of `vaire` built somewhere other than your Applications folder also counts as a different program.

So in practice:

- After you install a new version, expect a keychain prompt or two. Enter your Mac password and choose "Always Allow".
- Between updates, "Always Allow" should stick, and the hourly runs should go through without asking.
- If you click "Deny", or the prompt pops up while you're away, that run can't sign in. It will try again an hour later.

This goes away once Vaire.app is signed with an Apple Developer ID. macOS then recognises the app by its developer rather than by its exact build, so your answer carries over from one version to the next. The signed version will also be downloadable as a `.dmg` from the Releases page without macOS warning that it comes from an unidentified developer.

## For developers

```bash
cargo build
cargo test
scripts/build-macos-app.sh   # builds and signs target/Vaire.app
```

See [`CLAUDE.md`](CLAUDE.md) for the module layout and rules.

Claude Meetings content is exported by an hourly cloud scheduled task that follows [`cloud/claude-meetings.md`](cloud/claude-meetings.md).

### Settings reference

- `owner_name` and `owner_emails` identify you on your calendar and in your notes. `vaire init` pre-fills `owner_name` from the macOS account's full name.
- `owner_display_name` (optional) is the short name used in attendance notes such as "> [!note] Rodion was not present (declined)". When it is unset or blank, the first word of `owner_name` is used.
- Each note's front matter records your invitation and attendance as `owner_invited`, `owner_response` and `owner_attended`. Notes written by earlier versions used `kevin_invited`, `kevin_response` and `kevin_attended`. Those are still read, and a note gets the new keys the next time Vairë rewrites it. Notes that are already final are never rewritten, so they keep the old keys.

### Design documents

- Spec: [`docs/superpowers/specs/2026-12-02-vaire-local-app-design.md`](docs/superpowers/specs/2026-12-02-vaire-local-app-design.md)
- Plan: [`docs/superpowers/plans/2026-12-02-vaire-local-app.md`](docs/superpowers/plans/2026-12-02-vaire-local-app.md)
