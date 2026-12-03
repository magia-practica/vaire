//! Heading demotion for freshly fetched notes.
//!
//! Notes are embedded in a file whose own structure uses `## ` headings, so every
//! ATX heading inside them is pushed down two levels (capped at six). Lines inside
//! fenced code blocks and every other byte are left alone.

/// Returns the fence character and length if `line` opens or closes a code fence.
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ch = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = rest.chars().take_while(|c| *c == ch).count();
    (run >= 3).then(|| (ch, run, &rest[run..]))
}

pub fn demote_headings(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    let mut open: Option<(char, usize)> = None;
    for raw in s.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        if let Some((ch, len)) = open {
            if let Some((c, n, rest)) = fence(line) {
                if c == ch && n >= len && rest.trim().is_empty() {
                    open = None;
                }
            }
            out.push_str(raw);
            continue;
        }
        if let Some((c, n, rest)) = fence(line) {
            // A backtick fence's info string cannot contain a backtick.
            if c == '~' || !rest.contains('`') {
                open = Some((c, n));
                out.push_str(raw);
                continue;
            }
        }
        let hashes = raw.bytes().take_while(|b| *b == b'#').count();
        let heading = (1..=6).contains(&hashes) && matches!(raw.as_bytes().get(hashes), Some(b' ' | b'\t'));
        if heading {
            out.push_str(&"#".repeat((hashes + 2).min(6)));
            out.push_str(&raw[hashes..]);
        } else {
            out.push_str(raw);
        }
    }
    out
}
