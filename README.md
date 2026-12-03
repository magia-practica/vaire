# Vairë

Vairë is a local Rust app that writes one consistently structured markdown file per meeting into a notes repo. It collects notes from Granola, Gemini ("Notes by Gemini" docs in Google Drive) and Claude Meetings, matches them to calendar events, and merges action items, decisions and deadlines at the top.

Claude Meetings content is exported by an hourly cloud scheduled task that follows [`cloud/claude-meetings.md`](cloud/claude-meetings.md).

## Development

```bash
cargo build
cargo test
```

See [`CLAUDE.md`](CLAUDE.md) for the module layout and rules.

## Design documents

- Spec: [`docs/superpowers/specs/2026-12-02-vaire-local-app-design.md`](docs/superpowers/specs/2026-12-02-vaire-local-app-design.md)
- Plan: [`docs/superpowers/plans/2026-12-02-vaire-local-app.md`](docs/superpowers/plans/2026-12-02-vaire-local-app.md)

## Configuration notes

- `owner_name` and `owner_emails` identify you on your calendar and in your notes. `vaire init` pre-fills `owner_name` from the macOS account's full name.
- `owner_display_name` (optional) is the short name used in attendance callouts such as "> [!note] Rodion was not present (declined)". When unset or blank, the first word of `owner_name` is used.
- Each note's front matter records your invitation and attendance as `owner_invited`, `owner_response` and `owner_attended`. Notes written by earlier versions used `kevin_invited`, `kevin_response` and `kevin_attended`; those are still read, and a note gets the new keys the next time Vairë rewrites it. Notes that are already final are never rewritten, so they keep the old keys.
