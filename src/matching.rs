//! Attaches each source's notes to the right meeting and assigns stable keys.
//!
//! Everything here is a pure function of its inputs. Messages and warnings never carry meeting
//! content (titles, notes), only counts and keys.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, FixedOffset};

use crate::calendar::CalendarEvent;
use crate::config::Config;
use crate::model::{Signal, SourceName, Transcript};
use crate::sources::{Candidate, Fetched};
use crate::state::State;

/// A time match is "within 10 minutes" inclusive.
const WINDOW: Duration = Duration::seconds(600);

/// An exact calendar event ID match accepts a source start up to this long after the event's
/// end (and from `WINDOW` before its start), inclusive.
const LATE_SPAN: Duration = Duration::hours(6);

#[derive(Debug, Clone, PartialEq)]
pub struct Assembled {
    pub key: String,
    pub event: Option<CalendarEvent>,
    pub parts: BTreeMap<SourceName, (Candidate, Fetched)>,
    /// Signals implied by candidate flags that the part's own `signals` lack
    /// (a Granola capture flag without `GranolaCapturedByMe`).
    pub extra_signals: Vec<Signal>,
}

impl Assembled {
    /// The event's title, else the first part's in `SourceName::ALL` order.
    pub fn title(&self) -> String {
        match &self.event {
            Some(e) => e.title.clone(),
            None => self.parts.values().next().map(|(c, _)| c.title.clone()).unwrap_or_default(),
        }
    }

    /// The event's start, else the earliest part start.
    pub fn start(&self) -> DateTime<FixedOffset> {
        match &self.event {
            Some(e) => e.start,
            None => self.parts.values().map(|(c, _)| c.start).min().expect("an unscheduled meeting has parts"),
        }
    }

    /// The event's end, else the latest known part end (a part with no end counts as its start).
    pub fn end(&self) -> DateTime<FixedOffset> {
        match &self.event {
            Some(e) => e.end,
            None => self.parts.values().map(|(c, _)| c.end.unwrap_or(c.start)).max().expect("an unscheduled meeting has parts"),
        }
    }
}

/// Jaccard similarity as an exact fraction, so thresholds and ties never meet float rounding.
#[derive(Debug, Clone, Copy)]
struct Score {
    inter: u64,
    union: u64,
}

impl Score {
    fn qualifies(&self) -> bool {
        self.union > 0 && self.inter * 10 >= self.union * 3
    }
}

impl PartialEq for Score {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Score {}
impl PartialOrd for Score {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Score {
    fn cmp(&self, o: &Self) -> Ordering {
        // inter/union; an empty union (both titles empty) is 0.
        let (a, b) = (self.inter * o.union.max(1), o.inter * self.union.max(1));
        a.cmp(&b)
    }
}

fn tokens(title: &str) -> BTreeSet<String> {
    title.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_string).collect()
}

fn score(a: &str, b: &str) -> Score {
    let (a, b) = (tokens(a), tokens(b));
    Score { inter: a.intersection(&b).count() as u64, union: a.union(&b).count() as u64 }
}

fn delta(a: DateTime<FixedOffset>, b: DateTime<FixedOffset>) -> Duration {
    (a - b).abs()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Id,
    Title,
}

#[derive(Debug, Clone, Copy)]
struct Claim {
    cand: usize,
    event: usize,
    kind: Kind,
    score: Score,
    delta: Duration,
}

impl Claim {
    /// Smaller is better: ID claims first, then higher score, then smaller time offset.
    fn rank(&self) -> (Kind, std::cmp::Reverse<Score>, Duration) {
        (self.kind, std::cmp::Reverse(self.score), self.delta)
    }
}

fn base_id(key: &str) -> &str {
    key.split('_').next().unwrap_or(key)
}

/// The claim a candidate makes on one event, by rule 1, 2, then 3; `None` when it makes none.
fn claim_for(ci: usize, c: &Candidate, events: &[CalendarEvent]) -> Option<Claim> {
    // Rule 1: calendar event ID, confirmed by start time. A base ID matched against a recurring
    // instance names only the series, so it needs the ±10 minute window to pick the instance.
    // An exact key match names one event (a full recurring instance ID, or a non-recurring
    // event); sources such as Claude Meetings report a "last met" time after the event, so it
    // accepts a start from 10 minutes before the event's start to 6 hours after its end. Outside
    // ±10 minutes the title must also qualify, since a Claude Meetings project can carry an
    // earlier session's event ID. Exact matches win, then the closest instance.
    if let Some(id) = c.calendar_event_id.as_deref() {
        let hit = events
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                if delta(c.start, e.start) <= WINDOW {
                    e.key == id || base_id(&e.key) == id
                } else {
                    e.key == id
                        && c.start >= e.start - WINDOW
                        && c.start <= e.end + LATE_SPAN
                        && score(&c.title, &e.title).qualifies()
                }
            })
            .min_by_key(|(_, e)| (e.key != id, delta(c.start, e.start)));
        if let Some((ei, e)) = hit {
            return Some(Claim { cand: ci, event: ei, kind: Kind::Id, score: score(&c.title, &e.title), delta: delta(c.start, e.start) });
        }
    }
    // Rule 2: Gemini doc attached to the event.
    if c.source == SourceName::Gemini {
        let hit = events.iter().enumerate().filter(|(_, e)| e.gemini_doc_ids.contains(&c.id)).min_by_key(|(_, e)| delta(c.start, e.start));
        if let Some((ei, e)) = hit {
            return Some(Claim { cand: ci, event: ei, kind: Kind::Id, score: score(&c.title, &e.title), delta: delta(c.start, e.start) });
        }
    }
    // Rule 3: time and title; a source-provided hint stands in for the candidate's own start and title.
    let (title, start) = match &c.calendar_hint {
        Some((t, s)) => (t.as_str(), *s),
        None => (c.title.as_str(), c.start),
    };
    // A Yogurt recording that Yogurt says has no calendar link starts when the owner presses record,
    // which can be well into the meeting. Only when the ±10 minute pass finds no qualifying event,
    // a second pass accepts a start from 10 minutes before a timed event to (not including) its end.
    let late_recording = c.source == SourceName::Yogurt && c.calendar_link_absent && c.calendar_hint.is_none();
    let in_window = |e: &CalendarEvent| delta(start, e.start) <= WINDOW;
    let in_span = |e: &CalendarEvent| !e.all_day && start >= e.start - WINDOW && start < e.end;
    let passes: &[&dyn Fn(&CalendarEvent) -> bool] = if late_recording { &[&in_window, &in_span] } else { &[&in_window] };
    for in_time in passes {
        let scored: Vec<(usize, Score, Duration)> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| in_time(e))
            .map(|(ei, e)| (ei, score(title, &e.title), delta(start, e.start)))
            .filter(|(_, s, _)| s.qualifies())
            .collect();
        let Some(best) = scored.iter().map(|x| x.1).max() else { continue };
        let mut top = scored.iter().filter(|x| x.1 == best);
        let first = top.next()?;
        if top.next().is_some() {
            return None; // a tie attaches to none
        }
        return Some(Claim { cand: ci, event: first.0, kind: Kind::Title, score: first.1, delta: first.2 });
    }
    None
}

pub fn assemble(events: &[CalendarEvent], found: Vec<(Candidate, Fetched)>, state: &State, cfg: &Config) -> Vec<Assembled> {
    assemble_with_warnings(events, found, state, cfg).0
}

/// Like [`assemble`], also returning content-free warnings (key conflicts), one per conflict.
///
/// Matching is sticky: a candidate whose ID is already in `state.index` goes to that key's meeting
/// before any rule runs. The result does not depend on the order of `events` or `found`.
pub fn assemble_with_warnings(
    events: &[CalendarEvent],
    found: Vec<(Candidate, Fetched)>,
    state: &State,
    _cfg: &Config,
) -> (Vec<Assembled>, Vec<String>) {
    let mut warnings = Vec::new();

    // Deterministic input order: every later tiebreak by position is then a tiebreak by (source, id).
    let mut found = found;
    found.sort_by(|a, b| (a.0.source, &a.0.id).cmp(&(b.0.source, &b.0.id)));
    let mut events: Vec<CalendarEvent> = events.to_vec();
    events.sort_by(|a, b| a.key.cmp(&b.key));
    let events = &events[..];
    let event_at: BTreeMap<&str, usize> = events.iter().enumerate().map(|(i, e)| (e.key.as_str(), i)).collect();

    // Pins: the existing key whose source IDs include this candidate's ID or `other_ids`.
    // A candidate pinned to a final key is dropped now; it never reserves or creates a key.
    let mut dropped = vec![false; found.len()];
    let mut pin: Vec<Option<&str>> = vec![None; found.len()];
    for (i, (c, _)) in found.iter().enumerate() {
        let mut owners: Vec<(&String, &crate::state::IndexEntry)> = state
            .index
            .iter()
            .filter(|(_, e)| {
                e.source_ids.get(&c.source).is_some_and(|id| *id == c.id || c.other_ids.contains(id))
            })
            .collect();
        owners.sort_by(|a, b| a.1.end.cmp(&b.1.end).then(a.0.cmp(b.0)));
        if owners.len() > 1 {
            warnings.push(format!("a meeting source points at {} existing keys; using {}", owners.len(), owners[0].0));
        }
        if let Some((k, e)) = owners.first() {
            if e.status == "final" {
                dropped[i] = true;
            } else {
                pin[i] = Some(k.as_str());
            }
        }
    }

    // Pinned candidates take their key's meeting: an event in range, else a group with that key.
    // One part per source: a second pinned candidate of a source is unpinned and matched normally.
    let mut event_members: Vec<Vec<usize>> = vec![Vec::new(); events.len()];
    let mut pinned_groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for i in 0..found.len() {
        let Some(k) = pin[i] else { continue };
        let members = match event_at.get(k) {
            Some(&ei) => &mut event_members[ei],
            None => pinned_groups.entry(k).or_default(),
        };
        if members.iter().any(|&j| found[j].0.source == found[i].0.source) {
            pin[i] = None;
        } else {
            members.push(i);
        }
    }

    // Rules 1-3 for the rest: each candidate's claim, then at most one winner per (event, source).
    let free = |i: usize| !dropped[i] && pin[i].is_none();
    let claims: Vec<Claim> = (0..found.len())
        .filter(|&i| free(i))
        .filter_map(|i| claim_for(i, &found[i].0, events))
        .filter(|cl| !event_members[cl.event].iter().any(|&j| found[j].0.source == found[cl.cand].0.source))
        .collect();
    let mut groups: BTreeMap<(usize, SourceName), Vec<Claim>> = BTreeMap::new();
    for cl in claims {
        groups.entry((cl.event, found[cl.cand].0.source)).or_default().push(cl);
    }
    let mut attached: BTreeSet<usize> = BTreeSet::new();
    for ((ei, _), mut v) in groups {
        v.sort_by(|a, b| a.rank().cmp(&b.rank()));
        // A full tie attaches neither, whatever the rule.
        if v.len() == 1 || v[0].rank() != v[1].rank() {
            event_members[ei].push(v[0].cand);
            attached.insert(v[0].cand);
        }
    }

    // Rule 4: leftovers group by start and title; one part per source per group. Index-owned
    // groups are the starting groups and keep their keys.
    let mut left: Vec<usize> = (0..found.len()).filter(|&i| free(i) && !attached.contains(&i)).collect();
    left.sort_by_key(|&i| (found[i].0.start, found[i].0.source, i));
    let mut unsched: Vec<(Option<&str>, Vec<usize>)> = pinned_groups.into_iter().map(|(k, g)| (Some(k), g)).collect();
    for i in left {
        let c = &found[i].0;
        let fit = |g: &Vec<usize>| {
            g.iter().all(|&j| {
                let o = &found[j].0;
                o.source != c.source && delta(c.start, o.start) <= WINDOW && score(&c.title, &o.title).qualifies()
            })
        };
        let best = unsched
            .iter()
            .enumerate()
            .filter(|(_, (_, g))| fit(g))
            .max_by_key(|(gi, (_, g))| (g.iter().map(|&j| score(&c.title, &found[j].0.title)).min(), std::cmp::Reverse(*gi)))
            .map(|(gi, _)| gi);
        match best {
            Some(gi) => unsched[gi].1.push(i),
            None => unsched.push((None, vec![i])),
        }
    }

    // Build meetings: events in key order, then unscheduled groups.
    let mut slots: Vec<(Option<usize>, Option<&str>, Vec<usize>)> =
        event_members.into_iter().enumerate().map(|(ei, m)| (Some(ei), None, m)).collect();
    slots.extend(unsched.into_iter().map(|(k, g)| (None, k, g)));

    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for (ei, pinned_key, members) in slots {
        // Rule 5: an imported Yogurt copy of a Granola recording is dropped.
        let has_granola = members.iter().any(|&i| found[i].0.source == SourceName::Granola);
        let mut parts: BTreeMap<SourceName, (Candidate, Fetched)> = BTreeMap::new();
        for &i in &members {
            let c = &found[i].0;
            if has_granola && c.source == SourceName::Yogurt && c.imported {
                continue;
            }
            parts.insert(c.source, found[i].clone());
        }

        // Rule 6: the key. Pinned groups keep theirs; events use the event key; the rest derive one.
        let key = match (ei, pinned_key) {
            (Some(ei), _) => events[ei].key.clone(),
            (None, Some(k)) => k.to_string(),
            (None, None) => match parts.values().next() {
                Some((c, _)) => format!("unsched-{}-{}", c.source.as_str(), c.id),
                None => continue, // only a dropped imported copy: nothing to keep
            },
        };
        // Rules 7 and 8.
        let entry = state.index.get(&key);
        if entry.is_some_and(|e| e.status == "final") {
            continue;
        }
        let has_notes = parts.values().any(|(_, f)| f.notes.is_some());
        if !has_notes && !entry.is_some_and(|e| e.status == "open") {
            continue;
        }
        // Kept meetings only reserve keys, so a dropped slot never blocks another meeting.
        if !used.insert(key.clone()) {
            warnings.push(format!("key {key} would be used twice; dropping the later meeting"));
            continue;
        }

        let mut extra_signals = Vec::new();
        if let Some((c, f)) = parts.get(&SourceName::Granola) {
            if c.captured_by_me == Some(true) && !f.signals.contains(&Signal::GranolaCapturedByMe) {
                extra_signals.push(Signal::GranolaCapturedByMe);
            }
        }
        out.push(Assembled { key, event: ei.map(|i| events[i].clone()), parts, extra_signals });
    }
    (out, warnings)
}

/// The first part with a transcript in source priority order. A Granola transcript whose text is
/// `None` after a length mismatch still wins, as a link.
pub fn choose_transcript(parts: &BTreeMap<SourceName, (Candidate, Fetched)>) -> Option<Transcript> {
    SourceName::ALL.iter().find_map(|s| parts.get(s).and_then(|(_, f)| f.transcript.clone()))
}
