# Local app spike results

## Granola

Run 2026-12-02 by the controller with the owner's browser sign-in (`cargo run -- spike granola <scratch dir>`).

- **Dynamic client registration and PKCE sign-in:** accepted. The workspace did not block our client.
- **Refresh token:** returned, and a forced refresh works, so unattended hourly runs are possible.
- **Transcript of the newest meeting:** `total_chars` 12955, joined 12955, 1 page. The exact-length check passes.
- **Not yet exercised:** a multi-page transcript, because this meeting fit on one page. Task 8's tests cover paging with fixtures.
- **Outcome:** Task 8 (Granola adapter) runs. Task 16 (CSV import) is skipped.

## EventKit

Run on 2026-12-02 by the controller with the owner. Range 2026-11-20 to 2026-12-02. EventKit returned 148 events from 10 calendars. Google `primary` returned 68.

- **Calendar permission:** granted through `Vaire.app` (ad-hoc signed). The launchd run (a throwaway LaunchAgent, since removed) returned the same 148 keys as the direct run, so the TCC permission holds under launchd.
- **`~/Library/LaunchAgents` may not exist.** `install-schedule` must create it.
- **External ID shapes.** EventKit's `calendarItemExternalIdentifier` is the event's **iCalUID**, not the Google event ID. The shapes seen:
  - `<id>@google.com`
  - `<id>_R<YYYYMMDD>[T<HHMMSS>]@google.com`, for a split series ("this and following" edits)
  - `…@google.com/RID=<seconds since 2001-01-01T00:00:00Z>`, for detached (edited or moved) occurrences
  - a raw non-Google UID, for invitations from Outlook or Apple (`040000008200E…`, or a bare UUID)
- **Mapping to Google event IDs:**
  1. Strip `@google.com`, and strip a trailing `_R<date>` from the base.
  2. For non-Google UIDs, the base is `_` + lowercase, unpadded base32hex of the UID bytes.
  3. Take the original occurrence from `/RID=`, else from `occurrenceDate`. The suffix is `_YYYYMMDDTHHMMSSZ` (UTC) for timed events, `_YYYYMMDD` (local date) for all-day events.
- **Result with this mapping:** 53 of 53 regular Google events that EventKit returned have matching keys. That covers timed single, recurring and moved events, and all-day single events, across 37 accepted, 9 tentative, 3 declined, 2 needsAction and 2 without an RSVP.
- **EventKit lacks:**
  - 9 Google `workingLocation` entries. They never have notes, so this is irrelevant.
  - **5 meetings the owner declined.** Google's CalDAV sync drops some declined invitations. Declined meetings with notes are in scope (spec), so with EventKit they would lose their calendar metadata and the declined flag.
- **Outcome:**
  - `canonical_key` gets the mapping above.
  - The default `calendar.provider` becomes **`google`** (ruling in the ledger).
  - EventKit stays an option. It's correct for every event it has, and it's needed for non-Google calendars.
