use std::collections::HashMap;
use std::hash::Hash;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;

use crate::config::Config;
use crate::model::{ActionItem, Deadline, Decision, SourceName};

static LIST_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:[-*+]\s+)?(?:\[[ xX]\]\s*)?").unwrap());

static TRAILING_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let src = "(?:granola|yogurt|gemini|claude_meetings)";
    vec![
        // source tags
        Regex::new(&format!(r"\s*`{src}(?:\s*,\s*{src})*`\s*$")).unwrap(),
        Regex::new(r"\s*[📅✅]\s*\d{4}-\d{2}-\d{2}\s*$").unwrap(),
        Regex::new(r"(?i)\s*\bowner:\s*unassigned\s*$").unwrap(),
        // rendered owner link
        Regex::new(r"\s*—\s*\[\[[^\]]*\]\]\s*$").unwrap(),
    ]
});

const TRAILING: [char; 11] = [' ', '\t', '.', ',', ';', ':', '!', '?', '—', '–', '-'];

pub fn normalize_task_text(s: &str) -> String {
    let mut s = LIST_MARKER.replace(s, "").trim().to_string();
    let mut changed = true;
    while changed {
        changed = false;
        for pat in TRAILING_PATTERNS.iter() {
            if let Some(m) = pat.find(&s) {
                s.truncate(m.start());
                changed = true;
            }
        }
    }
    let lowered = s.to_lowercase();
    let joined = lowered.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.trim_end_matches(&TRAILING[..]).to_string()
}

fn owner_identity(email: &Option<String>, name: &Option<String>) -> Option<String> {
    if let Some(e) = email.as_deref().filter(|e| !e.is_empty()) {
        return Some(e.to_lowercase());
    }
    name.as_deref().filter(|n| !n.is_empty()).map(|n| n.to_lowercase())
}

fn union_sources(groups: &[&Vec<SourceName>]) -> Vec<SourceName> {
    SourceName::ALL
        .into_iter()
        .filter(|s| groups.iter().any(|g| g.contains(s)))
        .collect()
}

/// Group preserving first-seen order of keys.
fn group<T, K: Hash + Eq>(items: Vec<T>, key: impl Fn(&T) -> K) -> Vec<Vec<T>> {
    let mut index: HashMap<K, usize> = HashMap::new();
    let mut groups: Vec<Vec<T>> = Vec::new();
    for it in items {
        let k = key(&it);
        match index.get(&k) {
            Some(&i) => groups[i].push(it),
            None => {
                index.insert(k, groups.len());
                groups.push(vec![it]);
            }
        }
    }
    groups
}

pub fn merge_action_items(items: Vec<ActionItem>) -> Vec<ActionItem> {
    group(items, |i| (normalize_task_text(&i.text), owner_identity(&i.owner_email, &i.owner_name)))
        .into_iter()
        .map(|g| {
            let due: Option<NaiveDate> = g.iter().find_map(|i| i.due);
            let sources = union_sources(&g.iter().map(|i| &i.sources).collect::<Vec<_>>());
            let mut first = g.into_iter().next().unwrap();
            first.due = first.due.or(due);
            first.sources = sources;
            first
        })
        .collect()
}

pub fn merge_decisions(items: Vec<Decision>) -> Vec<Decision> {
    group(items, |d| normalize_task_text(&d.text))
        .into_iter()
        .map(|g| {
            let sources = union_sources(&g.iter().map(|i| &i.sources).collect::<Vec<_>>());
            let mut first = g.into_iter().next().unwrap();
            first.sources = sources;
            first
        })
        .collect()
}

pub fn merge_deadlines(items: Vec<Deadline>) -> Vec<Deadline> {
    group(items, |d| (d.date, normalize_task_text(&d.text)))
        .into_iter()
        .map(|g| {
            let sources = union_sources(&g.iter().map(|i| &i.sources).collect::<Vec<_>>());
            let mut first = g.into_iter().next().unwrap();
            first.sources = sources;
            first
        })
        .collect()
}

pub fn is_owner(item: &ActionItem, cfg: &Config) -> bool {
    if let Some(e) = item.owner_email.as_deref().filter(|e| !e.is_empty()) {
        if cfg.owner_emails.iter().any(|o| o.to_lowercase() == e.to_lowercase()) {
            return true;
        }
    }
    item.owner_name
        .as_deref()
        .is_some_and(|n| !n.is_empty() && n.to_lowercase() == cfg.owner_name.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CalendarConfig, Config, ExtractionConfig, GoogleConfig, SourcesConfig};
    use crate::model::SourceName::*;
    use chrono::NaiveDate;

    fn cfg() -> Config {
        Config {
            notes_repo_path: "r".into(),
            notes_folder: "n".into(),
            owner_name: "Rodion Raskolnikov".into(),
            owner_display_name: None,
            owner_emails: vec!["rodion.raskolnikov@example.com".into()],
            timezone: chrono_tz::UTC,
            backfill_start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            backfill_batch_size: 1,
            finalize_after_hours: 1,
            overlap_hours: 6,
            calendar: CalendarConfig::default(),
            sources: SourcesConfig::default(),
            extraction: ExtractionConfig::default(),
            google: GoogleConfig::default(),
            schedule: Default::default(),
        }
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn item(text: &str, name: Option<&str>, email: Option<&str>, due: Option<NaiveDate>, src: SourceName) -> ActionItem {
        ActionItem {
            text: text.into(),
            owner_name: name.map(Into::into),
            owner_email: email.map(Into::into),
            due,
            sources: vec![src],
        }
    }
    fn it(text: &str, name: Option<&str>, email: Option<&str>) -> ActionItem {
        item(text, name, email, None, Granola)
    }

    #[test]
    fn test_normalize() {
        let raw = "- [x] Draft spec — [[Rodion Raskolnikov]] 📅 2026-12-05 ✅ 2026-12-03 `granola`";
        assert_eq!(normalize_task_text(raw), normalize_task_text("Draft spec."));
        assert_eq!(normalize_task_text(raw), "draft spec");
        assert_eq!(normalize_task_text("- [ ] Send   Deck  owner: unassigned `gemini`"), "send deck");
    }

    #[test]
    fn test_merge_sources_order() {
        let a = item("Draft spec.", Some("Rodion Raskolnikov"), None, None, Gemini);
        let b = item("draft spec", Some("rodion raskolnikov"), None, None, Granola);
        let out = merge_action_items(vec![a, b]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].sources, vec![Granola, Gemini]);
        assert_eq!(out[0].text, "Draft spec.");
    }

    #[test]
    fn test_merge_due_fallback_and_email_identity() {
        let a = item("Do it", None, Some("K@x.com"), None, Granola);
        let b = item("do it", Some("Someone"), Some("k@x.com"), Some(d(2026, 12, 9)), ClaudeMeetings);
        let out = merge_action_items(vec![a, b]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].due, Some(d(2026, 12, 9)));
        assert_eq!(out[0].owner_name, None);
        assert_eq!(out[0].sources, vec![Granola, ClaudeMeetings]);
    }

    #[test]
    fn test_different_owners_not_merged() {
        let out = merge_action_items(vec![it("Do it", Some("A"), None), it("Do it", Some("B"), None)]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn test_merge_decisions_and_deadlines() {
        let dec = merge_decisions(vec![
            Decision { text: "Ship it.".into(), sources: vec![Gemini] },
            Decision { text: "ship it".into(), sources: vec![Granola] },
        ]);
        assert_eq!(dec, vec![Decision { text: "Ship it.".into(), sources: vec![Granola, Gemini] }]);
        let dl = merge_deadlines(vec![
            Deadline { date: d(2026, 12, 5), text: "Launch".into(), sources: vec![ClaudeMeetings] },
            Deadline { date: d(2026, 12, 5), text: "launch.".into(), sources: vec![Granola] },
            Deadline { date: d(2026, 12, 6), text: "Launch".into(), sources: vec![Granola] },
        ]);
        assert_eq!(dl.len(), 2);
        assert_eq!(dl[0].sources, vec![Granola, ClaudeMeetings]);
    }

    #[test]
    fn test_is_owner() {
        let c = cfg();
        assert!(is_owner(&it("x", None, Some("Rodion.Raskolnikov@example.com")), &c));
        assert!(is_owner(&it("x", Some("rodion raskolnikov"), None), &c));
        assert!(!is_owner(&it("x", Some("Other"), Some("o@x.com")), &c));
        assert!(!is_owner(&it("x", None, None), &c));
    }

    #[test]
    fn test_normalize_keeps_code_spans_and_interior_links() {
        let a = normalize_task_text("- [ ] Update `foo.py` — [[Rodion Raskolnikov]] `granola`");
        let b = normalize_task_text("- [ ] Update `bar.py` — [[Rodion Raskolnikov]] `granola`");
        assert_eq!(a, "update `foo.py`");
        assert_eq!(b, "update `bar.py`");
        let out = merge_action_items(vec![it("Update `foo.py`", Some("K"), None), it("Update `bar.py`", Some("K"), None)]);
        assert_eq!(out.len(), 2);
        assert_eq!(
            normalize_task_text("Ping [[Bob]] about it — [[Rodion Raskolnikov]] `granola`"),
            "ping [[bob]] about it"
        );
        assert_eq!(
            normalize_task_text("Draft spec — then ship — [[K]] ✅ 2026-12-03 `granola`"),
            "draft spec — then ship"
        );
    }

    #[test]
    fn test_normalize_strips_multi_source_tag() {
        assert_eq!(normalize_task_text("- [ ] Draft spec — [[K]] 📅 2026-12-05 `granola,gemini`"), "draft spec");
        assert_eq!(normalize_task_text("- [ ] Draft spec owner: unassigned `granola,gemini`"), "draft spec");
    }

    #[test]
    fn test_normalize_strips_yogurt_source_tag() {
        assert_eq!(normalize_task_text("- [ ] Draft spec `yogurt,gemini`"), "draft spec");
    }

    #[test]
    fn test_sources_follow_all_order_with_yogurt() {
        let out = merge_decisions(vec![
            Decision { text: "x".into(), sources: vec![Gemini, Yogurt] },
            Decision { text: "x".into(), sources: vec![ClaudeMeetings, Granola] },
        ]);
        assert_eq!(out[0].sources, vec![Granola, Yogurt, Gemini, ClaudeMeetings]);
    }
}
