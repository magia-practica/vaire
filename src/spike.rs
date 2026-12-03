//! Hidden `vaire spike granola <out_dir>`: proves Granola sign-in, transcript
//! paging and token refresh end to end. Prints only counts and booleans.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::auth::granola;
use crate::mcp::McpClient;

pub const GRANOLA_SPIKE_ALLOW: &[&str] = &["search_meetings", "get_meeting_transcript"];

/// `YYYY-MM-DD` (UTC) for `days_ago` days before now.
fn date_days_ago(days_ago: i64) -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let z = secs.div_euclid(86_400) - days_ago + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Text of the first `<tag ...>...</tag>` element, and the text with that element removed.
fn element<'a>(text: &'a str, tag: &str) -> Option<(&'a str, &'a str, &'a str)> {
    let open = text.find(&format!("<{tag}"))?;
    let body_start = open + text[open..].find('>')? + 1;
    let close = body_start + text[body_start..].find(&format!("</{tag}>"))?;
    Some((&text[..open], &text[body_start..close], &text[close + tag.len() + 3..]))
}

/// First attribute value `name="..."` found in `text`.
fn attr(text: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = text.find(&needle)? + needle.len();
    Some(text[start..start + text[start..].find('"')?].to_string())
}

/// The ID of the newest meeting in a `search_meetings` result (XML or JSON text).
fn newest_meeting_id(result: &str) -> Option<String> {
    let ok = |id: &str| !id.is_empty() && !id.starts_with("evt_");
    if let Ok(v) = serde_json::from_str::<Value>(result) {
        let list = v.get("meetings").or(v.get("results")).unwrap_or(&v);
        return list.as_array()?.iter().find_map(|m| {
            ["id", "meeting_id", "document_id"].iter().find_map(|k| m[k].as_str()).filter(|i| ok(i)).map(str::to_string)
        });
    }
    // Upcoming (evt_) meetings are listed separately; look only at recorded ones.
    let recorded = match element(result, "upcoming_meetings") {
        Some((before, _, after)) => format!("{before}{after}"),
        None => result.to_string(),
    };
    let mut rest = recorded.as_str();
    while let Some(i) = rest.find("<meeting ") {
        rest = &rest[i..];
        let tag = &rest[..rest.find('>')?];
        if let Some(id) = ["id", "meeting_id", "document_id"].iter().find_map(|k| attr(tag, k)).filter(|i| ok(i)) {
            return Some(id);
        }
        rest = &rest[1..];
    }
    None
}

struct Page {
    text: String,
    total_chars: usize,
    truncated: bool,
    next_offset: Option<usize>,
}

fn parse_page(raw: &str) -> Result<Page> {
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        let text = v["transcript"].as_str().ok_or_else(|| anyhow!("JSON page has no transcript string"))?;
        return Ok(Page {
            text: text.to_string(),
            total_chars: v["total_chars"].as_u64().ok_or_else(|| anyhow!("no total_chars"))? as usize,
            truncated: v["truncated"].as_bool().unwrap_or(false),
            next_offset: v["next_offset"].as_u64().map(|n| n as usize),
        });
    }
    let (before, body, after) = element(raw, "transcript").ok_or_else(|| anyhow!("no <transcript> element in page"))?;
    let outside = format!("{before}{after}");
    let open_tag = &raw[before.len()..raw[before.len()..].find('>').map(|i| before.len() + i).unwrap_or(raw.len())];
    let find = |name: &str| attr(open_tag, name).or_else(|| attr(&outside, name));
    Ok(Page {
        text: unescape_xml(body),
        total_chars: find("total_chars").and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("no total_chars"))?,
        truncated: find("truncated").as_deref() == Some("true"),
        next_offset: find("next_offset").and_then(|s| s.parse().ok()),
    })
}

pub async fn granola(out_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let token = granola::sign_in().await?;
    println!("signed in");
    let refresh_returned = token.refresh.is_some();

    let client = McpClient::connect_http(granola::RESOURCE, token.access, GRANOLA_SPIKE_ALLOW)
        .await
        .map_err(granola::mcp_error)?;
    let found = client
        .call("search_meetings", json!({"from_date": date_days_ago(7), "limit": 10}))
        .await
        .map_err(granola::mcp_error)?;
    let id = newest_meeting_id(&found).ok_or_else(|| anyhow!("no meetings found in the last 7 days"))?;

    let mut joined = String::new();
    let (mut pages, mut offset) = (0usize, 0usize);
    let total = loop {
        let raw = client
            .call(
                "get_meeting_transcript",
                json!({"meeting_id": id, "include_timestamps": true, "offset": offset}),
            )
            .await
            .map_err(granola::mcp_error)?;
        let page = match parse_page(&raw) {
            Ok(p) => p,
            Err(e) => {
                let dump = out_dir.join(format!("granola-{id}.unparsed-page.txt"));
                std::fs::write(&dump, &raw)?;
                bail!("could not parse transcript page ({e}); raw page saved to {}", dump.display());
            }
        };
        pages += 1;
        joined.push_str(&page.text);
        match (page.truncated, page.next_offset) {
            (true, Some(next)) if next > offset => offset = next,
            (true, _) => bail!("transcript is truncated but gave no usable next_offset"),
            (false, _) => break page.total_chars,
        }
        if pages > 500 {
            bail!("transcript paging did not finish after 500 pages");
        }
    };
    std::fs::write(out_dir.join(format!("granola-{id}.txt")), &joined).context("writing transcript")?;

    let refresh_works = match granola::force_refresh().await {
        Ok(_) => "yes".to_string(),
        Err(e) => format!("no ({e})"),
    };
    println!("meeting id: {id}");
    println!("total_chars: {total}");
    println!("joined chars: {}", joined.chars().count());
    println!("pages: {pages}");
    println!("refresh token returned: {refresh_returned}");
    println!("forced refresh works: {refresh_works}");
    Ok(())
}

/// `vaire spike granola-adapter [config.toml]`: runs the real adapter over the last 7 days (or
/// `VAIRE_SPIKE_DAYS`) and
/// prints counts only. The owner comes from the config, else `VAIRE_OWNER_NAME` /
/// `VAIRE_OWNER_EMAILS` (comma separated).
pub async fn granola_adapter(config: Option<&Path>) -> Result<()> {
    use crate::model::Signal;
    use crate::sources::granola::{microphone_lines, GranolaSource, GRANOLA_ALLOW};
    use crate::sources::{Source, SourceError};
    let (name, emails) = match config {
        Some(p) => {
            let c = crate::config::load_config(p).map_err(|e| anyhow!("{e}"))?;
            (c.owner_name, c.owner_emails)
        }
        None => (
            std::env::var("VAIRE_OWNER_NAME").unwrap_or_default(),
            std::env::var("VAIRE_OWNER_EMAILS").unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        ),
    };
    let days: i64 = std::env::var("VAIRE_SPIKE_DAYS").ok().and_then(|d| d.parse().ok()).unwrap_or(7);
    let src = GranolaSource::new(name, emails);
    let now = chrono::Utc::now();
    let listed = src.list(now - chrono::Duration::days(days), now).await.map_err(|e| anyhow!("{e}"))?;
    let count = |f: &dyn Fn(&crate::sources::Candidate) -> bool| listed.iter().filter(|c| f(c)).count();
    println!("candidates: {}", listed.len());
    println!("with other_ids: {}", count(&|c| !c.other_ids.is_empty()));
    println!(
        "captured_by_me true/false/unknown: {}/{}/{}",
        count(&|c| c.captured_by_me == Some(true)),
        count(&|c| c.captured_by_me == Some(false)),
        count(&|c| c.captured_by_me.is_none())
    );

    // Where captured_by_me comes from: field names only.
    let token = granola::access_token().await?;
    let client = McpClient::connect_http(granola::RESOURCE, token, GRANOLA_ALLOW).await.map_err(granola::mcp_error)?;
    let found = client
        .call("search_meetings", json!({"from_date": date_days_ago(days), "limit": 100}))
        .await
        .map_err(granola::mcp_error)?;
    let per_meeting_attr = found.matches(" captured_by_me=\"").count();
    let default_flag = attr(&found, "flag_defaults").is_some_and(|f| f.contains("captured_by_me="));
    println!("search meeting attribute `captured_by_me` present on {per_meeting_attr} meeting(s); flag_defaults has captured_by_me: {default_flag}");
    let ids: Vec<&str> = listed.iter().take(5).map(|c| c.id.as_str()).collect();
    if !ids.is_empty() {
        let got = client.call("get_meetings", json!({"meeting_ids": ids})).await.map_err(granola::mcp_error)?;
        println!("get_meetings `(note creator)` markers in first {} meeting(s): {}", ids.len(), got.matches("(note creator)").count());
    }

    let (mut notes_chars, mut transcript_chars, mut with_notes) = (0usize, 0usize, 0usize);
    let (mut copied, mut linked, mut none, mut pending, mut failed, mut unavailable) = (0usize, 0, 0, 0, 0, 0);
    let (mut mic, mut mic_meetings, mut spoke, mut shared) = (0usize, 0usize, 0usize, 0usize);
    let (mut m_chars, mut m_utf16, mut m_bytes, mut non_ascii, mut non_bmp) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for c in &listed {
        match src.fetch(c).await {
            Ok(f) => {
                if let Some(n) = &f.notes {
                    with_notes += 1;
                    notes_chars += n.chars().count();
                }
                match &f.transcript {
                    Some(t) => match (&t.text, t.expected_chars) {
                        (Some(text), Some(total)) => {
                            copied += 1;
                            transcript_chars += text.chars().count();
                            let n = microphone_lines(text);
                            mic += n;
                            mic_meetings += usize::from(n > 0);
                            m_chars += usize::from(text.chars().count() == total);
                            m_utf16 += usize::from(text.encode_utf16().count() == total);
                            m_bytes += usize::from(text.len() == total);
                            non_ascii += usize::from(!text.is_ascii());
                            non_bmp += usize::from(text.chars().any(|ch| ch.len_utf16() == 2));
                        }
                        _ => linked += 1,
                    },
                    None => none += 1,
                }
                spoke += usize::from(f.signals.contains(&Signal::SpokeInTranscript));
                shared += usize::from(f.signals.contains(&Signal::SharedNotListed));
            }
            Err(SourceError::Pending) => pending += 1,
            Err(SourceError::Failed(_)) => failed += 1,
            Err(SourceError::Unavailable(_)) => unavailable += 1,
        }
    }
    println!("fetched with notes: {with_notes}, notes chars: {notes_chars}");
    println!("transcripts copied: {copied}, linked (length mismatch): {linked}, none: {none}");
    println!("transcript chars: {transcript_chars}");
    println!("length matched total_chars by unit (of {copied} copied): scalar chars {m_chars}, utf-16 {m_utf16}, bytes {m_bytes}");
    println!("copied transcripts with non-ASCII: {non_ascii}, with non-BMP: {non_bmp}");
    println!("Microphone lines: {mic} across {mic_meetings} meeting(s)");
    println!("signals: spoke_in_transcript {spoke}, shared_not_listed {shared}");
    println!("pending: {pending}, failed: {failed}, unavailable: {unavailable}");
    Ok(())
}

/// `vaire spike eventkit <from> <to> <out.json>`: dates are `YYYY-MM-DD` local days in
/// `$VAIRE_TZ` (default `America/Los_Angeles`); `to` is inclusive. Writes keys, never titles.
pub fn eventkit(from: &str, to: &str, out: &Path) -> Result<()> {
    use chrono::{NaiveDate, TimeZone, Utc};
    let tz: chrono_tz::Tz = std::env::var("VAIRE_TZ")
        .unwrap_or_else(|_| "America/Los_Angeles".into())
        .parse()
        .map_err(|e| anyhow!("bad VAIRE_TZ: {e}"))?;
    let day = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").with_context(|| format!("bad date {s:?}"));
    let local_midnight = |d: NaiveDate| {
        tz.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
            .earliest()
            .map(|t| t.with_timezone(&Utc))
            .ok_or_else(|| anyhow!("no local midnight on {d}"))
    };
    let start = local_midnight(day(from)?)?;
    let end = local_midnight(day(to)?.succ_opt().unwrap())?;
    spike_eventkit(start, end, tz, out)
}

#[cfg(target_os = "macos")]
fn spike_eventkit(
    start: chrono::DateTime<chrono::Utc>,
    end: chrono::DateTime<chrono::Utc>,
    tz: chrono_tz::Tz,
    out: &Path,
) -> Result<()> {
    let rows = crate::calendar::eventkit::spike_rows(start, end, tz)?;
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(out, serde_json::to_vec_pretty(&rows)?).context("writing output")?;
    let recurring = rows.iter().filter(|r| r.key.contains('_')).count();
    let all_day = rows.iter().filter(|r| r.all_day).count();
    println!("events: {} (recurring-style keys: {recurring}, all-day: {all_day})", rows.len());
    println!("wrote {}", out.display());
    // Provider mapping check: counts only, never titles, names, emails or notes.
    let mapped = crate::calendar::eventkit::events_blocking(start, end, tz).map_err(|e| anyhow!("{e}"))?;
    println!(
        "provider events: {}, with attendees: {}, with self_response: {}, with meeting_link: {}",
        mapped.len(),
        mapped.iter().filter(|e| !e.attendees.is_empty()).count(),
        mapped.iter().filter(|e| e.self_response.is_some()).count(),
        mapped.iter().filter(|e| e.meeting_link.is_some()).count(),
    );
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn spike_eventkit(
    _: chrono::DateTime<chrono::Utc>,
    _: chrono::DateTime<chrono::Utc>,
    _: chrono_tz::Tz,
    _: &Path,
) -> Result<()> {
    bail!("EventKit is only available on macOS")
}

/// Hidden `vaire spike yogurt`: reads the local Yogurt app (read-only) and prints counts only.
pub async fn yogurt() -> Result<()> {
    use crate::sources::yogurt::{default_mcp_path, YogurtSource};
    use crate::sources::Source;
    let path = default_mcp_path().context("no default yogurt-mcp path on this OS")?;
    let src = YogurtSource::new(path);
    let now = chrono::Utc::now();
    let listed = src.list(now - chrono::Duration::days(30), now).await.map_err(|e| anyhow!("{e}"))?;
    println!("meetings listed: {}", listed.len());
    let (mut notes, mut transcript, mut me_lines, mut fetched) = (0usize, 0usize, 0usize, 0usize);
    for c in listed.iter().take(5) {
        let f = src.fetch(c).await.map_err(|e| anyhow!("{e}"))?;
        fetched += 1;
        notes += f.notes.as_deref().map_or(0, |n| n.chars().count());
        transcript += f.transcript.as_ref().and_then(|t| t.text.as_deref()).map_or(0, |t| t.chars().count());
        me_lines += usize::from(f.signals.contains(&crate::model::Signal::SpokeInTranscript));
    }
    println!("fetched: {fetched}");
    println!("notes chars: {notes}");
    println!("transcript chars: {transcript}");
    println!("meetings with is_me lines: {me_lines}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_first_recorded_meeting_not_upcoming() {
        let xml = r#"<upcoming_meetings><meeting id="evt_1" title="x"></meeting></upcoming_meetings>
<meetings_data count="2"><meeting id="not_abc" title="a"></meeting><meeting id="not_def"></meeting></meetings_data>"#;
        assert_eq!(newest_meeting_id(xml).as_deref(), Some("not_abc"));
        assert_eq!(newest_meeting_id(r#"{"meetings":[{"id":"not_j"}]}"#).as_deref(), Some("not_j"));
        assert_eq!(newest_meeting_id("<meetings_data count=\"0\"></meetings_data>"), None);
    }

    #[test]
    fn parses_xml_and_json_pages() {
        let xml = r#"<transcript meeting_id="m" total_chars="11" truncated="true" next_offset="5">a &amp; b</transcript>"#;
        let p = parse_page(xml).unwrap();
        assert_eq!((p.text.as_str(), p.total_chars, p.truncated, p.next_offset), ("a & b", 11, true, Some(5)));
        let p = parse_page(r#"{"transcript":"hi","total_chars":2,"truncated":false}"#).unwrap();
        assert_eq!((p.text.as_str(), p.total_chars, p.truncated), ("hi", 2, false));
    }

    #[test]
    fn date_is_iso() {
        let d = date_days_ago(0);
        assert_eq!(d.len(), 10);
        assert!(d.starts_with("20"));
    }
}

/// Hidden `vaire spike gemini [client_file]`: signs in to Google if no refresh token is stored,
/// lists Gemini docs since 2026-01-01 and reports the tab-boundary form of three of them (newest two
/// plus one from January 2026 when there is one). Prints only counts and shape descriptions.
pub async fn gemini(client_file: Option<std::path::PathBuf>) -> Result<()> {
    use chrono::{Datelike, TimeZone, Utc};

    use crate::auth::google;
    use crate::sources::gemini::{boundary_report, GeminiSource};
    use crate::sources::Source;

    let client_file = client_file
        .or_else(google::default_client_file)
        .ok_or_else(|| anyhow!("no Google client file; pass one or set HOME"))?;
    if !google::is_signed_in()? {
        println!("No Google refresh token stored; starting sign-in.");
        google::sign_in(&client_file).await?;
        println!("Signed in.");
    }
    let src = GeminiSource::new(google::KeyringAuth::new(client_file), chrono_tz::UTC, "", &[]);
    let from = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).single().context("date")?;
    let docs = src.list(from, Utc::now()).await.map_err(|e| anyhow!("{e}"))?;
    println!("gemini docs since 2026-01-01: {}", docs.len());
    let mut picks: Vec<&crate::sources::Candidate> = docs.iter().take(2).collect();
    let january = docs.iter().rev().find(|c| c.start.year() == 2026 && c.start.month() == 1);
    if let Some(j) = january.or(docs.last()) {
        if !picks.iter().any(|p| p.id == j.id) {
            picks.push(j);
        }
    }
    println!("january 2026 doc found: {}", january.is_some());
    for (i, c) in picks.iter().enumerate() {
        let (export, titles) = src.load_doc(&c.id).await.map_err(|e| anyhow!("{e}"))?;
        println!("doc {}: {}", i + 1, boundary_report(&export, &titles));
    }
    Ok(())
}
