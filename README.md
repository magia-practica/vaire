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
