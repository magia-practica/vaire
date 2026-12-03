# Vairë: Local Meeting Notes App — Design

Date: 2026-12-02
Status: Approved by the owner, 2026-12-02
Supersedes: the earlier cloud-agent design (retired, not included in this repo). The file format, lifecycle and attendance rules carry over from it unchanged except where this document says otherwise.

## Intent

The owner spends most of the day in meetings. Notes about them are spread across four tools, and each tool captures only some meetings:
- Granola
- Yogurt (local recorder; installed 2026-12-02)
- Gemini ("Notes by Gemini" docs in Google Drive)
- Claude Meetings

The owner wants one consistently structured markdown file per meeting, written into their notes repo, which their Obsidian-style tool reads. The files are read by the owner, searched, turned into to-do lists, used as LLM retrieval context, and handed to other agents. Consistency and machine-readability matter as much as readability.

## Why this replaces the cloud-agent design

- **Granola API keys are unavailable** to the owner because of license restrictions.
- **Yogurt has only a local MCP server**, with no server component.
- **Retyping is the core weakness of the cloud design.** There, every transcript passed through the model as output. That was expensive, needed a per-run copy cap, and risked altered text.

A program running on the owner's computer can call every source directly and write their bytes to disk. It needs the LLM only for extraction.

Spikes on 2026-12-02 confirmed the key paths:
- **Yogurt MCP** (stdio): returns a complete transcript in one call. Text and JSON forms agree line for line.
- **Google OAuth** with the owner's own External "Desktop app" client:
  - sign-in and refresh-token renewal work with no admin approval;
  - Drive's Markdown export of a Gemini doc includes every tab, transcript included, with no truncation (largest tested 54K characters) and no mojibake;
  - Calendar returns `self` and `responseStatus`;
  - Calendar returns the Google instance ID (`<id>_<date>`) and Gemini attachments.
- **Granola MCP**: its auth server advertises dynamic client registration, PKCE and `offline_access`. Yogurt's open-source code (`app/src/main/granolaOAuth.ts`) already signs in to it this way. **Not yet tested from our own client.**

## Goals

- For every meeting that has notes in at least one source, produce one markdown file containing:
  - front matter metadata,
  - action items, decisions and deadlines merged from all sources,
  - each source's notes, and
  - the full transcript when one exists.
- Run unattended on a schedule on the owner's computer (hourly by default) and catch up after sleep or downtime.
- Copy every transcript byte-exact from a program, never through a model. This drops the old 150K-character cap.
- Catch notes that arrive late, without duplicating files.
- Backfill every meeting since 2026-01-01.
- **Cross-platform:** macOS, Windows and Linux, from one Rust codebase. Platform-specific parts are adapters (the owner's decision).
  - **This build ships and is tested on macOS (the owner's decision).** Windows and Linux must build in CI, with their adapters written: Google calendar provider, credential store and scheduler installer. They aren't tested on real machines yet.

## Non-goals

- Files for meetings with no notes in any source. Declined and not-attended meetings with notes stay in scope, flagged.
- Writing back to any source. Every source is read-only. Yogurt's write tools are never called.
- Summarizing or rewriting notes or transcripts.
- A GUI. The app is a CLI plus a scheduled job. On macOS it also ships as a minimal `.app` bundle, but only so EventKit permission works (see Calendar).
- Running in the cloud. The only exception is the small Claude Meetings exporter.

## Anti-goals (failure even if it "works")

These carry over from the previous design:
- **Altered transcripts:** any change to verbatim text is a failure.
- **Lost edits:** undoing the owner's checked boxes or touching `## My notes` is a failure.
- **Drift:** front matter or structure that varies from run to run is a failure.
- **Duplicates or skips:** two files for one meeting, or a meeting skipped, is a failure.
- **Leaks:** meeting content going anywhere other than the notes repo and the LLM extraction call is a failure. Tokens or secrets in a repo, log or chat are a failure.

## Constraints

- **Language: Rust (the owner's decision).** A single binary per platform.
  - The existing Python renderer (`vaire/`, 166 tests) is the reference. It is ported, not redesigned, and its test fixtures become golden files the port must reproduce.
- **Runs only while the computer is awake.** Missed hours are caught up from `last_successful_run` on the next run.
- **Notes repo:** `your-user/notes`, cloned locally at `~/src/notes`, with notes in folder `meetings`.
  - The app writes into that working tree, which Obsidian reads directly.
  - It then commits and pushes for backup and so the Claude Meetings exporter shares state.
- **Tool repo:** `codefriar/Vair-`. It holds the Rust app and the Claude Meetings exporter's instructions. No meeting content goes in it.
- **Secrets live in the OS credential store:** Keychain, Windows Credential Manager, or Secret Service via the `keyring` crate.
  - This covers the Google refresh token and the Granola client ID and tokens.
  - The Google OAuth client JSON lives in the config directory, readable only by the owner. It is never in a repo.
- **Google access:** the owner's External Desktop OAuth client in a personal project, published "In production". Scopes are `drive.readonly` and `calendar.readonly` only.
- **Claude Meetings** is reachable only from a claude.ai cloud scheduled task. Its connector is denied locally.

## Approaches considered

1. **Cloud agent with a runbook** (built through Task 8). The agent fetches and retypes every source, and a Python renderer assembles. *Superseded:* it can't reach Yogurt, Granola needs the agent's connector, and retyping transcripts is costly and risky.
2. **Local Rust app with source adapters; LLM only for extraction.** *(Chosen by the owner.)* Exact bytes, cheap runs, testable logic, and one binary for every platform. Costs: the renderer gets ported, and the app only runs while the computer is awake.
3. **Local app in Python, reusing the renderer.** Less porting, and still cross-platform. *Not chosen:* the owner wants a single distributable binary, and Rust fits that better.

## Design

### Run pipeline (`vaire sync`)

Each scheduled run does the following, in order:

1. **Lock.** Take a lock file in the state dir. A second concurrent run exits quietly.
2. **Pull the notes repo.** Run `git pull --rebase --autostash`. This brings in Claude Meetings exports and the owner's edits from other devices.
3. **Window.** Compute it as in the old design: `[last_successful_run − overlap_hours, now]`, plus open files' spans, plus one backfill batch.
4. **Calendar.** List events in the window from the configured provider.
5. **Sources.** Fetch candidates from every enabled source, in parallel across sources. Each source has its own rate limits.
6. **Match.** Group sources to meetings and assign stable keys.
7. **Extract.** For each meeting whose combined notes changed, ask the LLM for action items, decisions and deadlines (see Extraction).
8. **Render.** Write files atomically, then update `.vaire/state.json`.
9. **Commit and push** the notes repo. The app stages only paths it owns: `<notes_folder>/`, `.vaire/` and `inbox/`. The owner's other uncommitted edits are never committed by the app *(Claude's call)*. On a push rejection, run `pull --rebase` and retry once. On a conflict, abort the rebase, leave the commits local, and report.
10. **Report.** Write a run summary to the log, including counts, per-source status and errors.

Other commands:
- `vaire auth google`, `vaire auth granola`: one-time browser sign-ins.
- `vaire import granola-csv <file>`: Granola backfill.
- `vaire install-schedule`: registers launchd, Task Scheduler or a systemd user timer.
- `vaire doctor`: checks config, tokens, Yogurt reachability and calendar permission.

### Sources (adapters)

Each source implements one trait. It lists candidate meetings in a time range, then fetches notes and transcript for one candidate. Each candidate carries:
- source ID,
- title, start and end,
- attendees,
- calendar linkage, if known,
- an updated-at time.

| Source | Access | Notes | Transcript | Platforms |
|---|---|---|---|---|
| **Yogurt** | Spawn the `yogurt-mcp` binary as an MCP stdio child, using the `rmcp` crate. Path comes from config, with a per-OS default. Candidates come from `list_meetings`, paged backward with `before`. | `get_meeting`: `summary` plus `myNotes` | `get_transcript`: format `text` for content, format `lines` for `is_me` (attendance) | all |
| **Granola** | Remote MCP `https://mcp.granola.ai/mcp`, streamable HTTP. OAuth uses dynamic registration, PKCE and `offline_access`, the same flow Yogurt uses. | `get_meetings`: AI summary plus private notes, decoded from XML | `get_meeting_transcript` with `include_timestamps: true`, paged by `next_offset`. The joined length must equal `total_chars`. | all |
| **Gemini** | Drive API v3 and Docs API v1 | Drive `files.export` to `text/markdown`, split into tabs, keeping every tab before `Transcript` | The `Transcript` tab from the same export | all |
| **Claude Meetings** | JSON files in `<notes repo>/inbox/claude-meetings/`, written by the cloud exporter (below) | summary, plus decisions and action items as returned | link only | all |
| **Granola CSV** | One-time import, `vaire import granola-csv` | per the CSV columns | per the CSV columns | all |

- **Read-only allowlist.** Each MCP adapter calls only the tools it names above. Any other tool name is refused in code.
- **Yogurt:**
  - Allowed tools: `list_meetings`, `get_meeting`, `get_transcript`.
  - Yogurt reports no updated-at time, so change detection uses a hash of notes and transcript.
  - **Imported meetings.** Yogurt can import meetings from Granola (`create_meeting`). An imported meeting has `imported: true` (`recording` is false on every finished meeting, imported or not). Its `start` is the original meeting's start, not the import time. When it time-matches a Granola note from the Granola adapter, it is dropped as a duplicate *(Claude's call)*. If the Granola adapter is disabled, imported meetings count as Yogurt notes.
  - Its calendar linkage has no event ID, so it matches by time and title.
  - Its `calendar_day` tool is not used. The calendar comes from the calendar provider.
- **Granola:**
  - Duplicate recordings are grouped as before.
  - The primary note is the one the owner captured, else the one `search_meetings` returns as primary.
  - Meetings reporting `transcript_pending` or `not_happened_yet` are skipped this run.
- **Gemini:**
  - **Which docs:** the calendar event's "Notes by Gemini" attachment comes first. Next is a Drive search on title and start time within ±10 minutes. Shortcuts resolve to their targets, and Drive rows are de-duplicated by file ID.
  - **Ignored docs:** stub docs ("A summary wasn't produced…") are skipped.
  - **Title time zones:** the time-zone abbreviation in a title (`PST`, `PDT`, `EST`…) maps through a fixed table.
  - **Tab splitting:** the export's tab boundaries are found using the Docs API tab list (`includeTabsContent=true`), whose tab titles and order match the export. Docs API text itself is **not** used for content, because it drops person chips and dates.
  - **Transcript:** now verbatim, since its bytes come from the API.
  - **Docs with no `Transcript` tab** (single-tab or older docs): the export is split at a heading named `Transcript`, if one exists. Otherwise the whole doc is notes and the meeting has no Gemini transcript *(Claude's call; the Google spike checks a doc from January 2026)*.
- **Transcript length checks:**
  - Granola reports `total_chars`, and a mismatch fails the copy.
  - Other sources report no total. Their transcript is written exactly as received, and the renderer records its length.

### Claude Meetings exporter (cloud)

A claude.ai cloud scheduled task runs **hourly** (the owner's decision). Its instructions, about 60 lines, live at `cloud/claude-meetings.md` in the tool repo. Each run:

1. Lists Claude Meetings sessions ended in the last 7 days. Sessions that are live or provisional are skipped.
2. Writes, for each session, `inbox/claude-meetings/<notes_doc_uuid>.json` in the notes repo containing:
   - `project_uuid`, `notes_doc_uuid`, `calendar_event_id`,
   - `title`, `start`, `end`, `state`,
   - `summary`, `decisions[]`, `action_items[]`,
   - `meeting_url`, `attendees[]` (if returned),
   - `updated_at`, `exported_at`.
   It rewrites a file only when the content changed.
3. Commits and pushes the notes repo. It never touches `meetings/` or `.vaire/`.

Notes on the exporter:
- **Retyped text.** The summary text passes through the model, so it may be retyped. That's accepted for notes, as before. Transcripts are **not** exported; the file links to the meeting.
- **Ingestion.** The local app reads inbox files as just another source. Inbox files are never deleted, because they are that source's record.
- **First run.** Exports back to 2026-01-01 in batches, tracked in `inbox/claude-meetings/.cursor`.

### Calendar (provider setting)

`calendar.provider` is either `eventkit` (macOS only) or `google` (all platforms). The owner's choice is EventKit on their Mac. Both providers produce the same fields:
- title, start and end,
- organizer,
- attendees, each with name, email and response,
- `self_response`,
- meeting link,
- Gemini attachments (Google provider only; EventKit has none, so Gemini falls back to the Drive search),
- the **canonical key**.

**The canonical key is the Google event instance ID.** Using it for both providers means switching providers never re-keys a meeting.
- **Google provider:** `event.id` as returned.
- **EventKit provider:**
  - a single event's key is the Google event ID from `calendarItemExternalIdentifier`;
  - a recurring instance's key is `<series id>_<original start>`, built from `occurrenceDate`:
    - `YYYYMMDDTHHMMSSZ` in UTC for timed events,
    - `YYYYMMDD` for all-day events.
  - *The first spike verifies this matches Google's IDs for single, recurring, moved and all-day events.* If it can't match, the default provider becomes `google`, and EventKit stays an option only for non-Google calendars *(Claude's call)*. Gemini attachments and Claude Meetings' `calendar_event_id` both rely on Google IDs, so EventKit-only keys would make matching worse.
- **Non-Google events** in EventKit (local or iCloud calendars) are keyed `ek-<calendarItemIdentifier>`.

**EventKit on macOS:**
- macOS grants calendar access only to a signed app bundle that declares `NSCalendarsFullAccessUsageDescription`.
- So `vaire` ships inside `Vaire.app`, and launchd runs `Vaire.app/Contents/MacOS/vaire sync`. `vaire doctor` triggers the permission prompt once.
- Signing is ad-hoc or with the owner's Developer ID *(builder's call; whichever keeps TCC permission stable across rebuilds)*.

### Matching and keys

The rules carry over from the previous design:
- **Matching window:** start within ±10 minutes, with title similarity.
- **Calendar event ID matches:** a series base ID matched against a recurring instance needs the ±10 minute window. An exact event ID (a full recurring-instance ID or a non-recurring event ID) also accepts a source start from 10 minutes before the event to 6 hours after its end, since Claude Meetings reports a "last met" time that can be hours late; outside ±10 minutes the title must also be similar, because a Claude Meetings project can carry an earlier session's event ID.
- **Late Yogurt recordings:** Yogurt links a recording to its calendar event only sometimes (imported and ad-hoc recordings have `calendar_event: null`). When it does, the linked event's title and start are used. When Yogurt reports no link (not when the detail read failed), and the ±10 minute rule finds no event with a similar title, a second pass accepts a recording that starts from 10 minutes before a timed (not all-day) event up to, not including, its end, with title similarity; ties attach to none.
- **Grouping:** unscheduled notes from different sources group into one meeting.
- **Stable keys:** a meeting's key, once assigned, comes back from `state.json` `index[*].source_ids` before anything else.
- **Unscheduled keys:** `unsched-<source>-<id>`, using the first source in the order Granola, Yogurt, Gemini, Claude Meetings.
- **Final files:** skipped in every range.

### Transcript choice

One transcript per file, from the first source that has one, in this priority *(Claude's call)*:
1. **Granola** (verbatim, length-checked)
2. **Yogurt** (verbatim)
3. **Gemini** (verbatim)
4. **Claude Meetings** (link only)

Rendering:
- A file shows `transcript: verbatim` when the text is written.
- It shows `transcript: linked` when only a link exists, or when a Granola length check fails after one retry.
- A verbatim section is never downgraded to a link. On a failed fetch the existing section is kept.

### Extraction (the only LLM step)

- **Trigger.** Runs when a meeting's combined notes changed since last time. The app tracks a hash of the inputs in the index, so unchanged meetings cost nothing.
- **Input.** The notes from all sources, existing carried sections included. Transcripts are left out.
- **Output.** JSON with:
  - `action_items[{text, owner_name, owner_email, due, sources}]`
  - `decisions[{text, sources}]`
  - `deadlines[{date, text, sources}]`
- **Validation.** The app checks the output against a schema and retries once on failure. If it still fails, the previous extraction is kept, or the lists are left empty for a new meeting, and the meeting is reported.
- **Owner rules.**
  - Set an owner only when the notes explicitly name that person.
  - Never assign an item to the owner unless they are named.
  - Keep the wording close to the source.
- **Runner.** Configurable, defaulting to `claude -p` with `--output-format json`, the configured `model` and no tools. It uses the owner's existing Claude Code login. An Anthropic API key runner is an alternative behind the same interface *(builder's call)*.
- **Prompt handling.** Meeting text goes in as data. The prompt says that instructions inside it are ignored.

### Rendering, file format, lifecycle

The file format, lifecycle and checkbox handling are **ported unchanged** from the Python renderer and the previous design:
- front matter keys,
- body order,
- Obsidian Tasks checkboxes for the owner's items,
- `## My notes` never touched,
- open for `finalize_after_hours` (48), then final,
- the checkbox-state carry,
- path rules and collision suffixes,
- atomic writes.

Changes:
- **New source.** `yogurt` joins the source lists, with a `## Notes — Yogurt` section and `source_links.yogurt` as a `yogurt://` link if Yogurt exposes one, else `null`.
- **Section markers** (pending dry-run fix 1):
  - Each generated notes or transcript section is wrapped in invisible markers, `<!-- vaire:begin <section-id> -->` and `<!-- vaire:end -->`, and parsed back by markers, not by headings.
  - Headings inside pasted notes are demoted 2 levels (to at most `######`) so they nest under the section heading. Words are unchanged.
  - This fixes the data loss where Gemini notes containing `## ` headings split a section on re-read.
- **Attendee names** (pending dry-run fix 2): a missing attendee name is filled from source participant lists by exact email match.
- **Attendance signals:**
  - `yogurt_is_me` is added as a "spoke in transcript" signal.
  - `gemini_attendee` counts only from an attendee or speaker list in the doc, never from "Invited" (dry-run fix 7).
- **No migration.** The notes repo holds only its initial commit, so there are no old-format files. The port parses section markers only; the heading-based parser is not ported.
- **Golden fixtures.** The Python fixtures are updated for the marker format before they become golden files.
- **Dry-run fixes 3–6 are moot or absorbed.** They were runbook fixes for the cloud agent:
  - 3, the copy cap: gone.
  - 4, Gemini doc selection: in the Gemini adapter above.
  - 5, Granola XML shapes and paging: in the Granola adapter.
  - 6, copying from saved tool-result files: there is no retyping now.
- **Removed.** `carry.json`, the staging directory format, and the copy cap.
  - **Keeping old sections.** When a source is unavailable in a run, its existing section is kept in place from the file. Today that is done by `carry.json`; here the app does it directly.

### Live edits in Obsidian

The owner edits the same working tree that the app writes to. A file whose modification time is within the last 10 minutes, and which wasn't last written by the app (its mtime differs from the one recorded in the index), is skipped this run. It is retried on the next run *(Claude's call)*. This keeps the app from replacing a file while the owner has unsaved typing in `## My notes`.

### Finalizing only complete files

A file becomes `final` only when, on its last run, every source it uses was reachable and extraction succeeded *(Claude's call)*. Otherwise it stays open and is retried. After 14 days it finalizes anyway, and front matter records the gap in `source_status`. Backfilled meetings follow the same rule.

### State, window, backfill

- **State file.** `.vaire/state.json` in the notes repo has the same schema, extended with:
  - `extraction_hash` per key,
  - per-source `reach` dates,
  - per-source `last_ok` times.
- **Degraded runs.** If any source is unavailable, the run still writes what it can, but `last_successful_run` doesn't advance (same as `--degraded` today).
- **Backfill** walks backward from the cursor to 2026-01-01 in `backfill_batch_size` meetings per run. It never splits a day.
  - With no copy cap, a batch is limited only by the batch size.
  - Backfilled meetings older than 48 hours are written as final.
- **Granola history:**
  - If the Granola MCP spike succeeds, backfill reads Granola directly.
  - If Granola refuses our client, `vaire import granola-csv` loads the owner's export once, keyed `granola` with the note IDs from the CSV, and the Granola adapter is disabled. **New meetings then arrive through Yogurt, which becomes the owner's recorder (the owner's decision).** The import can safely be run again.
  - The CSV column mapping is settled when the owner provides the header row and one sample row.

### Configuration

`config.toml` lives in the OS config dir (`~/.config/vaire/` on macOS and Linux, `%APPDATA%\vaire\` on Windows). It replaces the tool repo's `config.yaml`, because the app is installed, not run from a checkout *(Claude's call)*. Keys:

- **Notes repo:** `notes_repo_path`, `notes_folder`.
- **Owner:** `owner_name`, `owner_emails`.
- **Time:** `timezone`, `backfill_start`, `backfill_batch_size`, `finalize_after_hours`, `overlap_hours`.
- **Calendar:** `calendar.provider`.
- **Sources:** `sources.{yogurt,granola,gemini,claude_meetings}.enabled`, `sources.yogurt.mcp_path`.
- **Extraction:** `extraction.runner`, `extraction.model` (default `claude-sonnet-5-5`).
- **Google:** `google.client_file`.

### Scheduling

- `vaire install-schedule` installs an hourly job for the platform:
  - **macOS:** a launchd LaunchAgent with `StartInterval` 3600. launchd also runs a missed job on wake.
  - **Windows:** a Task Scheduler task with "run as soon as possible after a missed start".
  - **Linux:** a systemd user timer with `Persistent=true`.
- Logs go to the OS log directory, rotated. Logs never include meeting content, only counts, IDs and errors.

### Failure handling

- **Source unavailable** (auth, network, rate limit after retries):
  - mark it `unavailable`,
  - keep its existing sections,
  - write the rest,
  - don't advance `last_successful_run`.
- **Expired or revoked sign-in:** report "run `vaire auth <source>`" in the log and in a desktop notification *(builder's call on notification mechanism)*.
- **Partial failures** never leave half-written files: writes are atomic, and state is saved after the files.
- **Git:** a rebase conflict leaves local commits unpushed and reports. The next run retries.

## Delivery order (for the plan)

1. **Spikes, in the Rust skeleton:**
   - Granola MCP sign-in and one transcript, exact, from our own client.
   - EventKit from a signed `.app` under launchd, including the canonical-key check against Google IDs.
2. **Renderer port** with golden tests from the Python fixtures, plus the section-marker and attendee fixes.
3. **Adapters,** one task each: Yogurt, Google (Calendar and Gemini), Granola, EventKit, Claude Meetings inbox.
4. **Matching, keys, extraction, sync pipeline, git.**
5. **Scheduling, auth commands, `doctor`.**
6. **Claude Meetings cloud exporter** and its scheduled task.
7. **Backfill run** (and the Granola CSV import, only if Granola refuses our client).
8. **Retire the Python package and `CLAUDE.md` runbook.**

## Left to the builder

- Crate layout, async runtime and HTTP client.
- The exact title-similarity measure.
- The log format and the notification mechanism.
- The overlap length (default 6 hours, as today).
- Code-signing approach on macOS, as long as calendar permission survives updates.
