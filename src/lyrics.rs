//! Synced lyrics (F10): LRCLIB first (keyless, exact + search), then Better Lyrics TTML.
//! Results are cached on disk per artist+title. Behaviour follows NepTune's source order
//! and matcher tolerances, reimplemented from the public APIs.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::net;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LyricsHit {
    pub lines: Vec<LyricLine>,
    pub source: String,
}

fn options() -> net::Options {
    net::Options {
        connect_timeout: Duration::from_secs(5),
        timeout: Duration::from_secs(15),
        max_body: 1_048_576,
        https_only: true,
        ..Default::default()
    }
}

/// Strip `(…)`/`[…]` decorations and normalize whitespace ("Song (2009 Remaster)" → "Song").
pub fn clean_title(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Credit before any "feat."/"ft." tail (feat. credits break title matching on purpose).
pub fn clean_artist(artist: &str) -> String {
    let lower = artist.to_ascii_lowercase();
    let end = [" feat.", " ft.", " featuring "]
        .iter()
        .filter_map(|needle| lower.find(needle))
        .min()
        .unwrap_or(artist.len());
    artist[..end].trim().to_owned()
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Candidate score for LRCLIB search rows: exact title+artist echoes win, duration within
/// ±4 s (when known) is required to place at all. `None` = reject.
fn candidate_score(query_title: &str, query_artist: &str, duration_secs: Option<u64>, row: &Value) -> Option<i32> {
    let title = row.get("trackName").and_then(Value::as_str).unwrap_or("");
    let artist = row.get("artistName").and_then(Value::as_str).unwrap_or("");
    let (qt, qa) = (normalize(query_title), normalize(query_artist));
    let (rt, ra) = (normalize(title), normalize(artist));
    let mut score = 0;
    if rt == qt {
        score += 40;
    } else if rt.contains(&qt) || qt.contains(&rt) {
        score += 15;
    } else {
        return None;
    }
    if ra == qa && !qa.is_empty() {
        score += 30;
    } else if !qa.is_empty() && (ra.contains(&qa) || qa.contains(&ra)) {
        score += 10;
    }
    if let (Some(want), Some(got)) = (duration_secs, row.get("duration").and_then(Value::as_u64)) {
        let diff = want.abs_diff(got);
        if diff > 4 {
            return None;
        }
        score += (4 - diff as i32).max(0);
    }
    Some(score)
}

/// Parse LRC text: `[mm:ss.xx]line` (several stamps per line allowed), metadata tags skipped.
pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while rest.starts_with('[') {
            let Some(close) = rest.find(']') else { break };
            let tag = &rest[1..close];
            match parse_stamp(tag) {
                Some(ms) => stamps.push(ms),
                None => {
                    stamps.clear();
                    break;
                }
            }
            rest = rest[close + 1..].trim_start();
        }
        if stamps.is_empty() {
            continue;
        }
        let text = rest.trim().to_owned();
        for time_ms in stamps {
            lines.push(LyricLine { time_ms, text: text.clone() });
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    lines
}

fn parse_stamp(tag: &str) -> Option<u64> {
    let (min, sec) = tag.split_once(':')?;
    let min: u64 = min.trim().parse().ok()?;
    let (sec_s, frac) = match sec.split_once('.') {
        Some((s, f)) => (s, f),
        None => (sec, ""),
    };
    let secs: u64 = sec_s.trim().parse().ok()?;
    let frac_ms: u64 = {
        let digits: String = frac.chars().take(3).collect();
        let mut value: u64 = digits.parse().unwrap_or(0);
        for _ in digits.len()..3 {
            value *= 10;
        }
        value
    };
    Some((min * 60 + secs) * 1_000 + frac_ms)
}

/// Parse Better Lyrics TTML: one `<p>` per line with `begin` stamps; inner spans are words.
pub fn parse_ttml(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<p") {
        let after = &rest[start..];
        let Some(gt) = after.find('>') else { break };
        let attrs = &after[..gt];
        let Some(end) = after.find("</p>") else { break };
        let inner = &after[gt + 1..end];
        rest = &after[end + 4..];
        let Some(begin) = attr(attrs, "begin") else { continue };
        let Some(time_ms) = parse_ttml_time(&begin) else { continue };
        let line_text = strip_tags(inner).split_whitespace().collect::<Vec<_>>().join(" ");
        if !line_text.is_empty() {
            lines.push(LyricLine { time_ms, text: line_text });
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    lines
}

fn attr(attrs: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = attrs.find(&needle)? + needle.len();
    let tail = &attrs[start..];
    tail.find('"').map(|end| tail[..end].to_owned())
}

fn strip_tags(xml: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in xml.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// `mm:ss.mmm` or `hh:mm:ss.mmm` (also plain seconds) → milliseconds.
fn parse_ttml_time(text: &str) -> Option<u64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    let to_ms = |part: &str, scale: u64| -> Option<u64> {
        let (whole, frac) = match part.split_once('.') {
            Some((w, f)) => (w, f),
            None => (part, ""),
        };
        let whole: u64 = whole.parse().ok()?;
        let frac_ms = {
            let digits: String = frac.chars().take(3).collect();
            let mut value: u64 = digits.parse().unwrap_or(0);
            for _ in digits.len()..3 {
                value *= 10;
            }
            value
        };
        Some(whole * scale + if scale == 1_000 { frac_ms } else { 0 })
    };
    match parts.len() {
        1 => to_ms(parts[0], 1_000),
        2 => Some(to_ms(parts[0], 60_000)? + to_ms(parts[1], 1_000)?),
        3 => Some(to_ms(parts[0], 3_600_000)? + to_ms(parts[1], 60_000)? + to_ms(parts[2], 1_000)?),
        _ => None,
    }
}

fn get_json(url: &str) -> Option<Value> {
    let response = net::get(url, &options()).ok()?;
    if response.status != 200 {
        return None;
    }
    serde_json::from_slice(&response.body).ok()
}

fn query(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{k}={}", crate::api::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn from_lrclib(title: &str, artist: &str, duration_secs: Option<u64>) -> Option<LyricsHit> {
    // Exact lookup first (duration narrows it when known).
    let mut params = vec![("artist_name", artist), ("track_name", title)];
    let dur;
    if let Some(d) = duration_secs {
        dur = d.to_string();
        params.push(("duration", &dur));
    }
    if let Some(row) = get_json(&format!("https://lrclib.net/api/get?{}", query(&params))) {
        if let Some(hit) = hit_from_row(&row, "LRCLIB") {
            return Some(hit);
        }
    }
    let rows = get_json(&format!(
        "https://lrclib.net/api/search?{}",
        query(&[("track_name", title), ("artist_name", artist)])
    ))?
    .as_array()?
    .clone();
    let best = rows
        .iter()
        .filter_map(|row| candidate_score(title, artist, duration_secs, row).map(|s| (s, row)))
        .max_by_key(|(s, _)| *s);
    let (_, row) = best?;
    hit_from_row(row, "LRCLIB")
}

fn hit_from_row(row: &Value, source: &str) -> Option<LyricsHit> {
    if row.get("instrumental").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let synced = row.get("syncedLyrics").and_then(Value::as_str)?;
    let lines = parse_lrc(synced);
    (!lines.is_empty()).then(|| LyricsHit { lines, source: source.to_owned() })
}

fn from_better_lyrics(title: &str, artist: &str, duration_secs: Option<u64>) -> Option<LyricsHit> {
    let mut params = vec![("s", title), ("a", artist)];
    let dur;
    if let Some(d) = duration_secs {
        dur = d.to_string();
        params.push(("d", &dur));
    }
    let row = get_json(&format!("https://lyrics-api.boidu.dev/getLyrics?{}", query(&params)))?;
    let ttml = row.get("ttml").and_then(Value::as_str)?;
    // Another version's timing is useless: reject when its length disagrees by >4 s.
    if let (Some(want), Some(got)) = (duration_secs, ttml_body_dur_ms(ttml)) {
        if want.abs_diff(got / 1_000) > 4 {
            return None;
        }
    }
    let lines = parse_ttml(ttml);
    (!lines.is_empty()).then(|| LyricsHit { lines, source: "Better Lyrics".into() })
}

fn ttml_body_dur_ms(ttml: &str) -> Option<u64> {
    let pos = ttml.find("<body")?;
    let attrs = &ttml[pos..ttml[pos..].find('>')? + pos];
    parse_ttml_time(&attr(attrs, "dur")?)
}

/// Fetch synced lyrics: disc cache first, then LRCLIB, then Better Lyrics. `Ok(None)` = none found.
pub fn fetch_cached(artist: &str, title: &str, duration_secs: Option<u64>) -> Option<LyricsHit> {
    let (artist, title) = (clean_artist(artist), clean_title(title));
    if artist.is_empty() || title.is_empty() {
        return None;
    }
    if let Some(hit) = load_cache(&artist, &title) {
        return Some(hit);
    }
    let hit = from_lrclib(&title, &artist, duration_secs).or_else(|| from_better_lyrics(&title, &artist, duration_secs));
    if let Some(hit) = &hit {
        save_cache(&artist, &title, hit);
    }
    hit
}

pub fn cache_key(artist: &str, title: &str) -> String {
    format!("{}|{}", normalize(&clean_artist(artist)), normalize(&clean_title(title)))
}

fn cache_path(artist: &str, title: &str) -> Option<PathBuf> {
    crate::paths::data_dir().map(|dir| {
        dir.join("lyrics").join(format!("{}.json", cache_key(artist, title).replace('|', "-").replace(' ', "_")))
    })
}

fn load_cache(artist: &str, title: &str) -> Option<LyricsHit> {
    let bytes = std::fs::read(cache_path(artist, title)?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn save_cache(artist: &str, title: &str, hit: &LyricsHit) {
    let Some(path) = cache_path(artist, title) else { return };
    let Some(dir) = path.parent() else { return };
    let _ = std::fs::create_dir_all(dir);
    if let Ok(bytes) = serde_json::to_vec(hit) {
        let _ = std::fs::write(&path, bytes);
    }
}

/// Index of the line sounding at `position_ms` (the last line started at or before it).
pub fn line_at(lines: &[LyricLine], position_ms: u64) -> Option<usize> {
    let idx = lines.partition_point(|l| l.time_ms <= position_ms);
    idx.checked_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lrc_parse_stamps_and_metadata() {
        let text = "[ti:Song]\n[offset:0]\n[00:12.50]First line\n[00:15.00][00:20.25]Repeated\nplain no stamp\n[01:02.5]Minute";
        let lines = parse_lrc(text);
        assert_eq!(lines.len(), 4);
        assert_eq!((lines[0].time_ms, lines[0].text.as_str()), (12_500, "First line"));
        assert_eq!(lines[1].time_ms, 15_000);
        assert_eq!((lines[2].time_ms, lines[2].text.as_str()), (20_250, "Repeated"));
        assert_eq!(lines[3].time_ms, 62_500);
    }

    #[test]
    fn ttml_parse_lines() {
        let text = "<body dur=\"3:20.000\"><div><p begin=\"00:10.500\" end=\"00:12.000\"><span begin=\"00:10.500\">Hello</span> <span>world</span></p><p begin=\"00:12.000\">Next</p></div></body>";
        let lines = parse_ttml(text);
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0].time_ms, lines[0].text.as_str()), (10_500, "Hello world"));
        assert_eq!(lines[1].text, "Next");
        assert_eq!(ttml_body_dur_ms(text), Some(200_000));
    }

    #[test]
    fn cleaning_and_scoring() {
        assert_eq!(clean_title("Song (2009 Remaster) [Live]"), "Song");
        assert_eq!(clean_artist("Singer feat. Guest"), "Singer");
        let row = json!({"trackName":"Song","artistName":"Singer","duration":213,"syncedLyrics":"[00:01.00]x"});
        assert!(candidate_score("Song", "Singer", Some(214), &row).is_some());
        assert!(candidate_score("Song", "Singer", Some(300), &row).is_none());
        assert!(candidate_score("Other", "Singer", None, &row).is_none());
        let hit = hit_from_row(&row, "LRCLIB").unwrap();
        assert_eq!(hit.lines[0].text, "x");
        assert_eq!(line_at(&hit.lines, 500), None);
        assert_eq!(line_at(&hit.lines, 1_500), Some(0));
    }
}
