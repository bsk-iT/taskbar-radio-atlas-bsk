//! Station data model and the pure list logic ported from the original `RadioModel.js`.

use serde::{Deserialize, Serialize};

/// One radio station, already normalized (field limits from the original `radio-fetch`).
/// Serialized with the original's camelCase names so caches and `state.json` keep its schema.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Station {
    pub uuid: String,
    pub name: String,
    pub url: String,
    pub homepage: String,
    pub favicon: String,
    pub country: String,
    pub country_code: String,
    pub state: String,
    pub language: String,
    pub tags: String,
    pub codec: String,
    pub bitrate: f64,
    pub votes: f64,
    pub clicks: f64,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// Set when the coordinates were estimated from the country (`mergeGeoStations`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub estimated_location: bool,
}

pub fn clamp(value: f64, minimum: f64, maximum: f64) -> f64 {
    if value.is_nan() || minimum.is_nan() || maximum.is_nan() {
        f64::NAN
    } else {
        value.min(maximum).max(minimum)
    }
}

/// Station URLs in the directory are plain HTTP(S); anything else (file:, local paths) is refused.
pub fn is_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Favorites as an M3U playlist: `#EXTINF` carries the name, the URL follows.
pub fn stations_to_m3u(stations: &[Station]) -> String {
    let mut out = String::from("#EXTM3U\n");
    for station in stations {
        out.push_str(&format!("#EXTINF:-1,{}\n{}\n", clean_text(&station.name), station.url));
    }
    out
}

/// Parse an M3U/PLS-ish playlist into stations. Imported rows get a stable UUID derived from the
/// URL, so re-importing the same file dedupes instead of duplicating favorites.
pub fn parse_m3u(text: &str) -> Vec<Station> {
    let mut result = Vec::new();
    let mut pending_name: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("#extinf:")) {
            pending_name = line.rsplit_once(',').map(|(_, name)| clean_text(name));
            continue;
        }
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if is_http_url(line) {
            let name = pending_name.take().filter(|n| !n.is_empty()).unwrap_or_else(|| "Unknown station".into());
            result.push(Station { uuid: stable_uuid(line), name, url: line.to_owned(), ..Default::default() });
        } else {
            pending_name = None;
        }
        if result.len() >= 500 {
            break;
        }
    }
    result
}

/// Import the JSON form (a `Vec<Station>`; the same shape `state.json` stores).
pub fn stations_from_json(text: &str) -> Result<Vec<Station>, String> {
    let rows: Vec<Station> = serde_json::from_slice(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .take(500)
        .filter(|s| is_http_url(&s.url))
        .map(|mut s| {
            if s.uuid.is_empty() {
                s.uuid = stable_uuid(&s.url);
            }
            if s.name.is_empty() {
                s.name = "Unknown station".into();
            }
            s
        })
        .collect())
}

/// Deterministic UUID-shaped id for an imported URL (FNV-1a, two rounds). Identity only — it
/// never needs to resolve against the directory.
pub fn stable_uuid(seed: &str) -> String {
    fn fnv(bytes: &[u8], mut hash: u64) -> u64 {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        hash
    }
    let h1 = fnv(seed.as_bytes(), 0xcbf2_9ce4_8422_2325);
    let h2 = fnv(seed.as_bytes(), h1 ^ 0x9e37_79b9_7f4a_7c15);
    let all = format!("{h1:016x}{h2:016x}");
    format!("{}-{}-{}-{}-{}", &all[0..8], &all[8..12], &all[12..16], &all[16..20], &all[20..32])
}

/// One recorded play (F12): the station snapshot as played and when (epoch seconds).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlayEntry {
    pub station: Station,
    pub at: u64,
}

/// A named local mix derived from history (no network): stations ready for the queue.
#[derive(Clone, Debug, PartialEq)]
pub struct Mix {
    pub name: String,
    pub stations: Vec<Station>,
}

const WEEK_SECS: u64 = 7 * 24 * 60 * 60;

/// Derive the history mixes at `now` (epoch seconds): most played, this week, long forgotten.
/// Each station appears once per mix, with its latest snapshot; empty mixes are omitted.
pub fn derive_mixes(history: &[PlayEntry], now: u64) -> Vec<Mix> {
    use std::collections::HashMap;
    // uuid -> (count, latest snapshot, last played at); history is chronological.
    let mut stats: HashMap<String, (usize, Station, u64)> = HashMap::new();
    for entry in history {
        let slot = stats.entry(entry.station.uuid.clone()).or_insert((0, entry.station.clone(), entry.at));
        slot.0 += 1;
        slot.1 = entry.station.clone();
        slot.2 = entry.at;
    }
    let mut ranked: Vec<(&usize, &Station, &u64)> = stats.values().map(|(n, s, at)| (n, s, at)).collect();

    let mut by_count = ranked.clone();
    by_count.sort_by(|a, b| b.0.cmp(a.0).then(b.2.cmp(a.2)));
    let most_played: Vec<Station> = by_count.iter().take(50).map(|(_, s, _)| (*s).clone()).collect();

    let week_start = now.saturating_sub(WEEK_SECS);
    ranked.retain(|(_, _, at)| **at >= week_start);
    ranked.sort_by(|a, b| b.2.cmp(a.2));
    let this_week: Vec<Station> = ranked.iter().take(50).map(|(_, s, _)| (*s).clone()).collect();

    let mut forgotten: Vec<(&usize, &Station, &u64)> =
        stats.values().map(|(n, s, at)| (n, s, at)).filter(|(_, _, at)| **at < week_start).collect();
    forgotten.sort_by(|a, b| a.2.cmp(b.2));
    let long_forgotten: Vec<Station> = forgotten.iter().take(50).map(|(_, s, _)| (*s).clone()).collect();

    [
        Mix { name: "Mais tocadas".into(), stations: most_played },
        Mix { name: "Da semana".into(), stations: this_week },
        Mix { name: "Esquecidas".into(), stations: long_forgotten },
    ]
    .into_iter()
    .filter(|mix| !mix.stations.is_empty())
    .collect()
}

pub fn combine_stations(groups: &[&[Station]], maximum: Option<usize>, replace_duplicates: bool) -> Vec<Station> {
    let limit = maximum.filter(|&n| n > 0).unwrap_or(500);
    let mut output = Vec::new();
    let mut seen = std::collections::HashMap::new();
    for (group, rows) in groups.iter().enumerate() {
        for station in *rows {
            if station.uuid.is_empty() {
                continue;
            }
            if let Some(&index) = seen.get(&station.uuid) {
                if replace_duplicates && group > 0 {
                    output[index] = station.clone();
                }
            } else if output.len() < limit {
                seen.insert(&station.uuid, output.len());
                output.push(station.clone());
            }
        }
    }
    output
}

pub fn merge_stations(primary: &[Station], secondary: &[Station], maximum: Option<usize>) -> Vec<Station> {
    combine_stations(&[primary, secondary], maximum, true)
}

pub fn prioritize_stations(priority: &[Station], fallback: &[Station], maximum: Option<usize>) -> Vec<Station> {
    combine_stations(&[priority, fallback], maximum, false)
}

pub fn search_stations(stations: &[Station], query: &str, maximum: Option<usize>) -> Vec<Station> {
    let wanted = query.trim().to_lowercase();
    if wanted.is_empty() {
        return Vec::new();
    }
    let country = crate::geo::search_country_code(&wanted);
    stations
        .iter()
        .filter(|s| {
            country.is_some_and(|code| s.country_code.to_uppercase() == code)
                || [
                    s.name.as_str(),
                    if country.is_none() { s.country.as_str() } else { "" },
                    if country.is_none() { s.country_code.as_str() } else { "" },
                    &s.state,
                    &s.language,
                    &s.tags,
                    &s.codec,
                ]
                .iter()
                .any(|field| field.to_lowercase().contains(&wanted))
        })
        .take(maximum.filter(|&n| n > 0).unwrap_or(150))
        .cloned()
        .collect()
}

pub fn stations_for_country(stations: &[Station], code: &str, maximum: Option<usize>) -> Vec<Station> {
    let wanted = code.to_uppercase();
    if wanted.is_empty() {
        return Vec::new();
    }
    stations
        .iter()
        .filter(|s| s.country_code.to_uppercase() == wanted)
        .take(maximum.filter(|&n| n > 0).unwrap_or(150))
        .cloned()
        .collect()
}

pub fn utf8_length(text: &str) -> usize {
    text.len()
}

pub fn index_by_uuid(stations: &[Station], uuid: &str) -> Option<usize> {
    stations.iter().position(|s| s.uuid == uuid)
}

pub fn station_window(stations: &[Station], uuid: &str, maximum: Option<usize>) -> Vec<Station> {
    let Some(index) = index_by_uuid(stations, uuid) else {
        return Vec::new();
    };
    let mut limit = stations.len().min(maximum.filter(|&n| n > 0).unwrap_or(500));
    loop {
        let start = (index + stations.len() - (limit - 1) / 2) % stations.len();
        let output: Vec<_> = (0..limit).map(|i| &stations[(start + i) % stations.len()]).collect();
        if serde_json::to_vec(&output).is_ok_and(|json| json.len() < 4_194_304) {
            return output.into_iter().cloned().collect();
        }
        if limit == 1 {
            return Vec::new();
        }
        limit = (limit / 2).max(1);
    }
}

pub fn clean_text(value: &str) -> String {
    let filtered: String = value
        .chars()
        .filter(|&c| {
            !matches!(c,
        '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}' | '\u{00ad}' |
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' |
        '\u{2060}'..='\u{2069}' | '\u{feff}')
        })
        .collect();
    filtered.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn compact_tags(tags: &str, maximum: Option<usize>) -> String {
    let mut parts = Vec::new();
    for part in tags.split(',').map(clean_text) {
        if !part.is_empty() && !parts.contains(&part) {
            parts.push(part);
        }
        if parts.len() >= maximum.filter(|&n| n > 0).unwrap_or(2) {
            break;
        }
    }
    parts.join(" · ")
}

#[derive(Debug, PartialEq, Eq)]
pub struct TrackParts {
    pub artist: String,
    pub title: String,
}

/// Slot kinds by uuid shape: plain 11-char video ids are music tracks, `vid:` marks videos.
pub const KIND_RADIO: u8 = 0;
pub const KIND_TRACK: u8 = 1;
pub const KIND_VIDEO: u8 = 2;
pub const KIND_PODCAST: u8 = 3;
pub const KIND_FILE: u8 = 4;
pub const KIND_SUBSONIC: u8 = 5;

pub fn slot_kind(uuid: &str) -> u8 {
    if uuid.starts_with("pod:") {
        KIND_PODCAST
    } else if uuid.starts_with("subsonic:") {
        KIND_SUBSONIC
    } else if uuid.starts_with("file:") {
        KIND_FILE
    } else if uuid.starts_with("vid:") {
        KIND_VIDEO
    } else if uuid.len() == 11 && !uuid.contains(':') {
        KIND_TRACK
    } else {
        KIND_RADIO
    }
}

pub fn track_parts(raw_title: &str, station_name: &str) -> TrackParts {
    let cleaned = clean_text(raw_title);
    let mut title = cleaned.trim_start_matches(|c: char| c.is_whitespace() || ":|-–—·".contains(c)).trim();
    let station = clean_text(station_name);
    // Like the original: compare lowercased text (Rust applies the same final-sigma rule as JS),
    // then cut the title at the station name's UTF-16 length.
    let prefix_end = (!station.is_empty() && title.to_lowercase().starts_with(&station.to_lowercase()))
        .then(|| {
            let units = station.encode_utf16().count();
            let mut seen = 0;
            title.char_indices().map(|(index, c)| (index, c.len_utf16())).chain([(title.len(), 0)]).find_map(
                |(index, width)| {
                    let at = (seen == units).then_some(index);
                    seen += width;
                    at
                },
            )
        })
        .flatten();
    if let Some(end) = prefix_end {
        let rest = &title[end..];
        if rest.is_empty() {
            title = "";
        } else {
            let trimmed = rest.trim_start();
            let separator = trimmed.chars().next();
            let spaced = rest.len() != trimmed.len()
                && separator.is_some_and(|c| "-–—|·:/".contains(c))
                && trimmed.chars().nth(1).is_some_and(char::is_whitespace);
            if spaced || separator.is_some_and(|c| ":|·".contains(c)) {
                title = rest.trim_start_matches(|c: char| c.is_whitespace() || ":|-–—·/".contains(c)).trim();
            }
        }
    }
    for (index, c) in title.char_indices() {
        if "-–—".contains(c)
            && title[..index].ends_with(char::is_whitespace)
            && title[index + c.len_utf8()..].starts_with(char::is_whitespace)
        {
            let artist = title[..index].trim();
            let song = title[index + c.len_utf8()..].trim();
            if !artist.is_empty() && !song.is_empty() {
                return TrackParts { artist: artist.into(), title: song.into() };
            }
        }
    }
    TrackParts { artist: String::new(), title: title.into() }
}

pub fn join_parts(parts: &[&str]) -> String {
    let mut output = Vec::new();
    for part in parts {
        let clean = clean_text(part);
        let trimmed = clean.trim_matches(|c: char| c.is_whitespace() || "·|,-".contains(c));
        if !trimmed.is_empty() && !output.iter().any(|s: &String| s == trimmed) {
            output.push(trimmed.to_owned());
        }
    }
    output.join(" · ")
}

pub fn station_meta(station: &Station) -> String {
    let bitrate = if station.bitrate > 0.0 { format!("{} kbps", station.bitrate) } else { String::new() };
    join_parts(&[&station.country_code, &station.codec, &bitrate])
}

pub fn station_details(station: &Station, tag_limit: Option<usize>) -> String {
    let meta = station_meta(station);
    let tags = compact_tags(&station.tags, tag_limit);
    let mut parts = vec![meta.as_str()];
    if !tags.is_empty() {
        parts.extend(tags.split(" · "));
    }
    join_parts(&parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_lists_and_text() {
        let rows: Vec<_> = (0..8).map(|i| Station { uuid: format!("queue-{i}"), ..Station::default() }).collect();
        assert_eq!(
            station_window(&rows, "queue-0", Some(5)).iter().map(|s| s.uuid.as_str()).collect::<Vec<_>>(),
            ["queue-6", "queue-7", "queue-0", "queue-1", "queue-2"]
        );
        assert_eq!(clean_text("\u{200f}  Radio\u{200b}  Breza \u{7}"), "Radio Breza");
        assert_eq!(compact_tags("jazz, soul, jazz", None), "jazz · soul");
        assert_eq!(
            track_parts("Radio Breza: Artist - Song", "Radio Breza"),
            TrackParts { artist: "Artist".into(), title: "Song".into() }
        );
        assert_eq!(track_parts("Rockwell - Song", "Rock").artist, "Rockwell");
        let countries = vec![
            Station { country_code: "US".into(), ..Station::default() },
            Station { country_code: "GB".into(), ..Station::default() },
        ];
        assert_eq!(search_stations(&countries, "USA", None).len(), 1);
        assert_eq!(search_stations(&countries, "UK", None).len(), 1);
        let huge = vec![Station { uuid: "huge".into(), name: "x".repeat(4_194_304), ..Station::default() }];
        assert!(station_window(&huge, "huge", None).is_empty());
        let large: Vec<_> = (0..16)
            .map(|i| Station { uuid: i.to_string(), homepage: "漢".repeat(100_000), ..Station::default() })
            .collect();
        let window = station_window(&large, "0", None);
        assert_eq!(window.len(), 8);
        assert!(serde_json::to_vec(&window).expect("serialize").len() < 4_194_304);
        let mut refreshed = rows[0].clone();
        refreshed.name = "fresh".into();
        assert_eq!(merge_stations(&rows, &[refreshed.clone()], Some(2))[0].name, "fresh");
        assert_eq!(prioritize_stations(&rows, &[refreshed], Some(2))[0].name, "");
        assert_eq!(track_parts("Radio Breza - Song", "Radio Breza").title, "Song");
        assert_eq!(track_parts("Radio Breza", "Radio Breza").title, "");
        assert_eq!(track_parts("Radiohead - Creep", "Radio").artist, "Radiohead");
        let short = track_parts("K: Artist - Song", "K");
        assert_eq!((short.artist.as_str(), short.title.as_str()), ("Artist", "Song"));
        // Kelvin sign lowercases to a 1-byte `k`: the cut must follow the title's own boundary.
        let kelvin = track_parts("\u{212A}: Artist - Song", "k");
        assert_eq!((kelvin.artist.as_str(), kelvin.title.as_str()), ("Artist", "Song"));
        assert_eq!(track_parts("école fm: Artist - Song", "ÉCOLE FM").artist, "Artist");
        assert_eq!(track_parts("ΟΣ: Artist - Song", "ος").artist, "Artist");
    }

    #[test]
    fn mixes_from_history() {
        let station = |id: &str, name: &str| Station { uuid: id.into(), name: name.into(), ..Default::default() };
        let now = 30 * 24 * 3600;
        let old = now - 20 * 24 * 3600;
        let recent = now - 3600;
        let history = vec![
            PlayEntry { station: station("a", "A old"), at: old },
            PlayEntry { station: station("a", "A new"), at: recent },
            PlayEntry { station: station("a", "A newest"), at: recent + 10 },
            PlayEntry { station: station("b", "B"), at: old + 100 },
            PlayEntry { station: station("c", "C"), at: recent },
        ];
        assert!(derive_mixes(&[], now).is_empty());
        let mixes = derive_mixes(&history, now);
        assert_eq!(mixes.len(), 3);
        // Most played: A (3x, latest snapshot) first, then C (newer), then B.
        assert_eq!(mixes[0].name, "Mais tocadas");
        assert_eq!(mixes[0].stations.iter().map(|s| s.uuid.as_str()).collect::<Vec<_>>(), vec!["a", "c", "b"]);
        assert_eq!(mixes[0].stations[0].name, "A newest");
        // This week: A and C only, newest first.
        assert_eq!(mixes[1].stations.iter().map(|s| s.uuid.as_str()).collect::<Vec<_>>(), vec!["a", "c"]);
        // Forgotten: only B (A was replayed this week).
        assert_eq!(mixes[2].name, "Esquecidas");
        assert_eq!(mixes[2].stations.len(), 1);
        assert_eq!(mixes[2].stations[0].uuid, "b");
    }

    #[test]
    fn transfer_m3u_and_json() {
        let rows = vec![
            Station {
                uuid: "u1".into(),
                name: "Rádio Um".into(),
                url: "https://a.example/stream".into(),
                ..Default::default()
            },
            Station {
                uuid: "u2".into(),
                name: "Rádio Dois".into(),
                url: "http://b.example:8000/x".into(),
                ..Default::default()
            },
        ];
        let m3u = stations_to_m3u(&rows);
        assert_eq!(
            m3u,
            "#EXTM3U\n#EXTINF:-1,Rádio Um\nhttps://a.example/stream\n#EXTINF:-1,Rádio Dois\nhttp://b.example:8000/x\n"
        );
        let back = parse_m3u(&m3u);
        assert_eq!(back.len(), 2);
        assert_eq!((back[0].name.as_str(), back[0].url.as_str()), ("Rádio Um", "https://a.example/stream"));
        assert_eq!(back[0].uuid, stable_uuid("https://a.example/stream"));
        assert_eq!(back[0].uuid.len(), 36);
        // PLS headers and non-http lines are skipped; a bare URL still imports.
        let messy = parse_m3u("#EXTM3U\n#EXTGRP:x\nhttps://c.example/s\nfile:///local.mp3\n");
        assert_eq!(messy.len(), 1);
        assert_eq!(messy[0].name, "Unknown station");
        let json = stations_from_json(
            r#"[{"name":"J","url":"https://j.example/s"},{"name":"F","url":"file:///x.mp3"},{"url":"https://k.example/s"}]"#,
        )
        .unwrap();
        assert_eq!(json.len(), 2);
        assert_eq!(json[1].name, "Unknown station");
        assert!(stations_from_json("{}").is_err());
    }
}
