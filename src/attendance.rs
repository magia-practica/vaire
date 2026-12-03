use crate::model::Signal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attended {
    Yes,
    No,
    Unknown,
}

pub fn resolve_attendance(signals: &[Signal], owner_response: Option<&str>) -> (Attended, Vec<String>) {
    let presence: Vec<String> = signals
        .iter()
        .filter(|s| **s != Signal::SharedNotListed)
        .map(|s| s.as_str().to_string())
        .collect();
    if !presence.is_empty() {
        return (Attended::Yes, presence);
    }
    let mut evidence = Vec::new();
    if owner_response == Some("declined") {
        evidence.push("declined".to_string());
    }
    if signals.contains(&Signal::SharedNotListed) {
        evidence.push("shared_not_listed".to_string());
    }
    if !evidence.is_empty() {
        return (Attended::No, evidence);
    }
    (Attended::Unknown, Vec::new())
}

/// `evidence` is the second element returned by `resolve_attendance`.
pub fn attendance_callout(owner: &str, attended: Attended, owner_response: Option<&str>, evidence: &[String]) -> Option<String> {
    match attended {
        Attended::Yes => None,
        Attended::Unknown => Some(format!("> [!note] {owner}'s attendance is unknown")),
        Attended::No => {
            if owner_response == Some("declined") || evidence.iter().any(|e| e == "declined") {
                Some(format!("> [!note] {owner} was not present (declined)"))
            } else {
                Some(format!("> [!note] {owner} was not present (not on the invite or in the transcript)"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Signal::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn test_presence_signal_wins_over_declined() {
        assert_eq!(
            resolve_attendance(&[GranolaCapturedByMe], Some("declined")),
            (Attended::Yes, s(&["granola_captured_by_me"]))
        );
    }

    #[test]
    fn test_presence_signals_keep_order_and_exclude_shared() {
        let r = resolve_attendance(&[SpokeInTranscript, SharedNotListed, GeminiAttendee], None);
        assert_eq!(r, (Attended::Yes, s(&["spoke_in_transcript", "gemini_attendee"])));
    }

    #[test]
    fn test_declined() {
        assert_eq!(resolve_attendance(&[], Some("declined")), (Attended::No, s(&["declined"])));
    }

    #[test]
    fn test_shared_not_listed() {
        assert_eq!(resolve_attendance(&[SharedNotListed], None), (Attended::No, s(&["shared_not_listed"])));
    }

    #[test]
    fn test_declined_and_shared() {
        assert_eq!(
            resolve_attendance(&[SharedNotListed], Some("declined")),
            (Attended::No, s(&["declined", "shared_not_listed"]))
        );
    }

    #[test]
    fn test_unknown() {
        assert_eq!(resolve_attendance(&[], Some("accepted")), (Attended::Unknown, vec![]));
        assert_eq!(resolve_attendance(&[], None), (Attended::Unknown, vec![]));
    }

    #[test]
    fn test_callouts() {
        assert_eq!(
            attendance_callout("Rodion", Attended::No, Some("declined"), &s(&["declined"])).as_deref(),
            Some("> [!note] Rodion was not present (declined)")
        );
        assert_eq!(
            attendance_callout("Rodion", Attended::No, None, &s(&["shared_not_listed"])).as_deref(),
            Some("> [!note] Rodion was not present (not on the invite or in the transcript)")
        );
        assert_eq!(
            attendance_callout("Rodion", Attended::No, Some("declined"), &s(&["declined", "shared_not_listed"])).as_deref(),
            Some("> [!note] Rodion was not present (declined)")
        );
        assert_eq!(
            attendance_callout("Rodion", Attended::Unknown, None, &[]).as_deref(),
            Some("> [!note] Rodion's attendance is unknown")
        );
        assert_eq!(attendance_callout("Rodion", Attended::Yes, None, &s(&["granola_captured_by_me"])), None);
    }
}
