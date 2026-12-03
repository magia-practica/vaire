use chrono::{DateTime, FixedOffset};
use chrono_tz::Tz;

pub const MAX_FILENAME: usize = 120;
const FORBIDDEN: &str = "/\\:*?\"<>|#^[]";
const STRIP: [char; 3] = [' ', '-', '.'];

fn sanitize(title: &str) -> String {
    let replaced: String = title
        .chars()
        .map(|c| if FORBIDDEN.contains(c) { '-' } else { c })
        .collect();
    // Collapse whitespace runs to one space, then runs of '-' to one '-'.
    let mut out = String::with_capacity(replaced.len());
    let mut prev_ws = false;
    for c in replaced.chars() {
        if c.is_whitespace() {
            if !prev_ws {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(c);
            prev_ws = false;
        }
    }
    let mut collapsed = String::with_capacity(out.len());
    let mut prev_dash = false;
    for c in out.chars() {
        if c == '-' {
            if !prev_dash {
                collapsed.push('-');
            }
            prev_dash = true;
        } else {
            collapsed.push(c);
            prev_dash = false;
        }
    }
    collapsed.trim_matches(&STRIP[..]).to_string()
}

pub fn meeting_relpath(folder: &str, start: DateTime<FixedOffset>, title: &str, tz: Tz) -> String {
    let local = start.with_timezone(&tz);
    let prefix = format!("{} ", local.format("%Y-%m-%d %H%M"));
    let mut name = sanitize(title);
    if name.is_empty() {
        name = "Untitled".into();
    }
    let room = MAX_FILENAME - prefix.chars().count() - ".md".len();
    let cut: String = name.chars().take(room).collect();
    let cut = cut.trim_end_matches(&STRIP[..]);
    let name = if cut.is_empty() { "Untitled" } else { cut };
    format!("{}/{}/{}/{}{}.md", folder, local.format("%Y"), local.format("%m"), prefix, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use chrono_tz::America::Los_Angeles as TZ;

    fn dt(s: &str) -> DateTime<chrono::FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }
    fn name(p: &str) -> &str {
        p.rsplit('/').next().unwrap()
    }

    #[test]
    fn test_slash_and_colon() {
        let p = meeting_relpath("meetings", dt("2026-12-01T16:00:00-08:00"), "Raskolnikov / Sonya Weekly 1:1", TZ);
        assert_eq!(p, "meetings/2026/12/2026-12-01 1600 Raskolnikov - Sonya Weekly 1-1.md");
    }

    #[test]
    fn test_hostile_chars_and_trailing_space() {
        let p = meeting_relpath("meetings", dt("2026-12-01T16:00:00-08:00"), "Myshkin <> Karamazov & Sons | Weekly Sync ", TZ);
        assert_eq!(name(&p), "2026-12-01 1600 Myshkin - Karamazov & Sons - Weekly Sync.md");
        for c in "<>|/\\:*?\"#^[]".chars() {
            assert!(!name(&p).contains(c));
        }
    }

    #[test]
    fn test_obsidian_chars_and_dots() {
        let p = meeting_relpath("m", dt("2026-12-01T16:00:00-08:00"), "  ..[Plan] #1 ^x..  ", TZ);
        assert_eq!(name(&p), "2026-12-01 1600 Plan- -1 -x.md");
    }

    #[test]
    fn test_timezone_conversion() {
        let p = meeting_relpath("meetings", dt("2026-12-02T13:00:00-05:00"), "Sync", TZ);
        assert_eq!(name(&p), "2026-12-02 1000 Sync.md");
    }

    #[test]
    fn test_date_rolls_in_tz() {
        let p = meeting_relpath("meetings", dt("2026-12-02T03:00:00+00:00"), "Sync", TZ);
        assert_eq!(p, "meetings/2026/12/2026-12-01 1900 Sync.md");
    }

    #[test]
    fn test_empty_title() {
        assert!(name(&meeting_relpath("meetings", dt("2026-12-02T10:00:00-08:00"), "", TZ)).ends_with(" Untitled.md"));
        assert!(name(&meeting_relpath("meetings", dt("2026-12-02T10:00:00-08:00"), " /: ", TZ)).ends_with(" Untitled.md"));
    }

    #[test]
    fn test_long_title_truncated() {
        let p = meeting_relpath("meetings", dt("2026-12-02T10:00:00-08:00"), &"a".repeat(300), TZ);
        assert!(name(&p).chars().count() <= 120 && name(&p).ends_with(".md"));
        let p = meeting_relpath("meetings", dt("2026-12-02T10:00:00-08:00"), &"word ".repeat(60), TZ);
        assert!(name(&p).chars().count() <= 120);
        let stem = &name(&p)[..name(&p).len() - 3];
        assert!(!stem.ends_with([' ', '-', '.']));
    }
}
