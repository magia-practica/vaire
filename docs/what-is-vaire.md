# What is Vairë?

Vairë turns scattered meeting notes into one file per meeting. It collects what your note-taking tools captured, matches each set of notes to the meeting on your calendar, and writes a single tidy markdown file into a folder you choose, with the action items, decisions and deadlines at the top.

It runs on your own computer, on macOS, Windows and Linux. This page is also on the web at [magia-practica.github.io/vaire](https://magia-practica.github.io/vaire/).

```mermaid
flowchart LR
    G[Granola<br/>notes and transcript] --> M
    N[Notes by Gemini<br/>Google Meet docs in Drive] --> M
    C[Claude Meetings<br/>through a cloud exporter] --> M
    Y[Yogurt<br/>if it is installed] --> M
    M{{Matched to the meeting<br/>on your calendar}} --> F[One markdown file<br/>in your notes folder]
```

## Why it exists

If you spend your day in meetings, the notes about them end up spread across several tools, and each tool only catches some of the meetings. One meeting might be in Granola, the next only in a Google Meet "Notes by Gemini" document, another only in Claude Meetings.

Vairë gathers all of them into one place, in one consistent format. You can read the files, search them, turn them into a to-do list, or hand them to other tools and AI agents as context. Because every file has the same structure, both people and programs can rely on it.

The folder can be any ordinary folder, which makes it a good fit for note apps that read markdown files, such as Obsidian. If the folder is a git repository, Vairë commits each sync, and if the repository has a remote, such as a private GitHub repository, it pushes too.

It runs on your own computer, not as a cloud service, so it can read each source directly and copy what it finds straight to disk.

## What a file holds

Here is a file, trimmed slightly. It is the test file in this repository, with made-up people and example.com addresses ([full version](../tests/fixtures/expected/basic.md)).

```markdown
---
title: Weekly Product Sync
date: 2026-12-02
start: '2026-12-02T12:00:00-07:00'
duration_minutes: 30
attendees:
- name: Rodion Raskolnikov
  response: accepted
- name: Bob Sample
  response: tentative
owner_attended: true
sources: [granola, gemini]
has_transcript: true
transcript: verbatim
status: open
---

## Action items
- [ ] Draft the beta announcement — [[Rodion Raskolnikov]] 📅 2026-12-09 `granola,gemini`
- Send the revised pricing sheet — [[Bob Sample]] `granola,gemini`

## Decisions
- Ship the beta on the new date `granola`

## Deadlines
- 2026-12-15 — Beta launch `granola,gemini`

## Notes — Granola
- Reviewed the launch checklist.
- Agreed to ship the beta on the new date.

## Notes — Gemini
Summary: The team reviewed the launch checklist and settled the beta date.

## Transcript (source: granola)
Alice: Let us start with the checklist.
Rodya: Looks good to me.
Bob: I will send pricing.

## My notes
```

1. **Front matter.** The meeting's title, time, organizer and attendees with their responses, whether you were invited and attended, which sources had notes, and links back to each one.
2. **Action items, decisions and deadlines**, merged from every source. Each line says which sources mentioned it. Your own action items are checkboxes in the format the Obsidian Tasks plugin uses, with due dates.
3. **Each source's notes**, under its own heading.
4. **The full transcript** when one exists, copied word for word.
5. **`## My notes`**, a section that is yours. Vairë never writes to it.

## What it promises

- **Your sources stay untouched.** Vairë only reads from Granola, Google Drive, your calendar and Claude Meetings. It never changes anything in them.
- **Transcripts are exact.** A transcript is copied byte for byte by the program, never passed through an AI model, so nothing is reworded or cut.
- **Your edits are kept.** Boxes you tick stay ticked, `## My notes` is never touched, and a file you edited in the last few minutes is left alone until you finish.
- **Late notes, no duplicates.** Notes that arrive after the meeting are added to the same file. A file stays open for at least 48 hours, longer if a source was unreachable, then becomes final and is no longer rewritten.
- **Your meeting content goes nowhere else.** It goes only to your notes folder (and its git remote, if it has one), and to Claude when picking out action items. You can turn that step off.
- **Sign-ins stay in your system's vault.** Google, Granola and Anthropic credentials live in the macOS keychain, Windows Credential Manager or your Linux keyring, never in a file or a repository.

## How it runs

A small menu-bar app sets Vairë up and shows how the last sync went. A schedule built into your system runs the sync in the background, every hour by default (or every 15 or 30 minutes, or every 2 or 4 hours), whether or not the menu-bar app is open. If your computer was asleep, the next run catches up on what it missed.

From the menu you can sync now, open your notes folder, change settings or run a health check. Each line that needs attention, such as an expired sign-in, takes you to the setting that fixes it.

To pick out action items, decisions and deadlines, Vairë asks Claude. It can use Claude Code if you have it installed and signed in, or an Anthropic API key, which is billed per use to that account. Or you can turn the step off. Your notes are still written, just without those three lists.

Everything the app does also works from a terminal, for machines with no desktop.

## Get started

Download the installer for your system from the [Releases page](https://github.com/magia-practica/vaire/releases). Each file has a `.sha256` file beside it.

| System | File | Install |
| --- | --- | --- |
| macOS | `Vaire-v<version>.dmg` | Open it and drag Vaire to Applications. Signed and notarized, for Apple silicon and Intel. |
| Windows | `Vaire-<version>-x64.msi` | Double-click it. It isn't signed, so choose "More info", then "Run anyway" the first time. |
| Debian, Ubuntu | `vaire_<version>_amd64.deb` | `sudo apt install ./vaire_<version>_amd64.deb` |
| Other Linux | `Vaire-<version>-x86_64.AppImage` | Make it executable, then run it. |

The first run walks you through setup:

1. Your name, the email addresses people invite you on, and the folder for your notes.
2. Your calendar and which sources to read.
3. If you use Google Calendar or Gemini notes, a five-minute guide to creating your own free Google sign-in client. Google asks each person to do this to read their own Drive and Calendar.
4. How to pick out action items: Claude Code, an Anthropic API key, or off.
5. A health check, with a Fix button on anything that fails.
6. How often to sync. Finishing saves your settings, installs the schedule and runs the first sync.

The full guide, including the command line and building from source, is in the [README](../README.md).
