# Transcript fidelity spike — results

Date: 2026-12-02
Meeting: a 50-minute 1:1 recorded in Granola (2 pages via `get_meeting_transcript` full read with timestamps)

## Method
- A one-off cloud scheduled task (Sonnet 5.5, Granola connector only) read the full transcript in pages and copied it into a file with the Write tool. It pushed the file to a throwaway branch in the notes repo.
- The owner exported the same transcript from the Granola app, which is the only copy not retyped by a model.
- The two copies were compared word by word after removing the format differences (timestamps, speaker labels and line breaks differ between the app export and the connector).

## Results
| Check | Result |
|---|---|
| Characters written vs Granola `total_chars` | 51,973 vs 51,973 (exact) |
| Words, spike vs app export | 6,421 vs 6,421 |
| Word-level diff | 0 differences (SequenceMatcher ratio 1.0) |
| Tool results saved to files by the cloud runtime | None. Both pages (~39 KB and ~14 KB) came back inline. |

## Decision
- `transcript_mode: verbatim`.
- `raw_capture: none`. CLAUDE.md must have the agent copy transcript text itself, page by page. There is no file to `cp`.
- Granola's `total_chars` counts **characters, not bytes** (the transcript has 49 em dashes, so its UTF-8 size is 52,071 bytes). The per-transcript fidelity check must compare character counts. The staging field is renamed from `expected_bytes` to `expected_chars`.
- Keep the per-transcript character check in every run. One clean spike doesn't guarantee every later copy will be clean.

The throwaway branch was deleted after the comparison. No transcript text is stored in this repo.
