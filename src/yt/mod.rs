//! Anonymous Innertube (YouTube Music) client — F9 layer 1.
//!
//! Behaviour ported from NepTune's documented client choices (reimplemented, no code copied):
//! catalog (`search`/`next`/`browse`) rides the WEB_REMIX identity on music.youtube.com with a
//! per-session visitor id, and the `player` endpoint is walked over device clients that answer
//! with plain (unciphered) stream URLs. Ciphered formats (signature decipher, PoToken) are
//! later layers; a client that only returns those is reported, not silently mangled.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::model::Station;
use crate::net;

const MUSIC_BASE: &str = "https://music.youtube.com/youtubei/v1";
const YT_BASE: &str = "https://www.youtube.com/youtubei/v1";
const WEB_REMIX_VERSION: &str = "1.20260707.12.00";
const WEB_REMIX_CLIENT_ID: &str = "67";
const WEB_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";
const HL: &str = "pt-BR";
const GL: &str = "BR";

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: Option<u64>,
    pub thumb: String,
    /// Slot kind for favorites/history identity (`model::KIND_*`); playback always uses `url`.
    pub kind: u8,
}

impl Track {
    /// Queue slot in the radio player's station shape: `uuid` carries the kind prefix
    /// (`vid:`/`pod:`/plain) so saved lists stay per-mode, while `url` keeps the bare
    /// video id the player recognises as a VOD slot (see `is_video_id` there).
    pub fn to_station(&self) -> Station {
        Station {
            uuid: match self.kind {
                crate::model::KIND_VIDEO => format!("vid:{}", self.video_id),
                crate::model::KIND_PODCAST => format!("pod:{}", self.video_id),
                _ => self.video_id.clone(),
            },
            name: self.title.clone(),
            url: self.video_id.clone(),
            homepage: format!("https://music.youtube.com/watch?v={}", self.video_id),
            favicon: self.thumb.clone(),
            tags: self.artist.clone(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug)]
pub struct StreamChoice {
    pub url: String,
    pub itag: u64,
    pub mime: String,
    pub bitrate_kbps: u64,
    pub client_name: String,
    /// Headers the media fetch must repeat (googlevideo checks UA/origin against the minting client).
    pub media_headers: Vec<(String, String)>,
}

/// One `player` endpoint identity. Versions are load-bearing: stale ones are refused with
/// HTTP 400 before playability, so this list is a walk, not a constant.
#[derive(Clone, Copy)]
pub struct PlayerClient {
    pub name: &'static str,
    pub version: &'static str,
    pub client_id: &'static str,
    pub user_agent: &'static str,
    pub os_name: Option<&'static str>,
    pub os_version: Option<&'static str>,
    pub device_make: Option<&'static str>,
    pub device_model: Option<&'static str>,
    pub android_sdk: Option<u32>,
    pub origin: Option<&'static str>,
}

impl PlayerClient {
    fn api_base(&self) -> &'static str {
        if self.origin == Some("https://music.youtube.com") {
            MUSIC_BASE
        } else {
            YT_BASE
        }
    }

    fn context_client(&self, visitor: Option<&str>) -> Value {
        let mut client = json!({
            "clientName": self.name,
            "clientVersion": self.version,
            "hl": HL,
            "gl": GL,
        });
        if let Some(v) = visitor {
            client["visitorData"] = json!(v);
        }
        for (key, value) in [
            ("osName", self.os_name),
            ("osVersion", self.os_version),
            ("deviceMake", self.device_make),
            ("deviceModel", self.device_model),
        ] {
            if let Some(value) = value {
                client[key] = json!(value);
            }
        }
        if let Some(sdk) = self.android_sdk {
            client["androidSdkVersion"] = json!(sdk);
        }
        client
    }

    fn media_headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![("User-Agent".to_owned(), self.user_agent.to_owned())];
        if let Some(origin) = self.origin {
            headers.push(("Origin".to_owned(), origin.to_owned()));
            headers.push(("Referer".to_owned(), format!("{origin}/")));
        }
        headers
    }
}

/// Direct-URL clients first (no cipher, no proof-of-origin token): Quest VR (≤1.65 — newer
/// builds are SABR-only), iPhone, YouTube Music Android, then TVHTML5 for flagged IPs.
pub const PLAYER_CLIENTS: [PlayerClient; 4] = [
    PlayerClient {
        name: "ANDROID_VR",
        version: "1.65.10",
        client_id: "28",
        user_agent: "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
        os_name: Some("Android"),
        os_version: Some("12L"),
        device_make: Some("Oculus"),
        device_model: Some("Quest 3"),
        android_sdk: Some(32),
        origin: None,
    },
    PlayerClient {
        name: "IOS",
        version: "21.26.4",
        client_id: "5",
        user_agent: "com.google.ios.youtube/21.26.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
        os_name: Some("iPhone"),
        os_version: Some("18.3.2.22D82"),
        device_make: Some("Apple"),
        device_model: Some("iPhone16,2"),
        android_sdk: None,
        origin: None,
    },
    PlayerClient {
        name: "ANDROID_MUSIC",
        version: "8.39.42",
        client_id: "21",
        user_agent: "com.google.android.apps.youtube.music/8.39.42 (Linux; U; Android 15; en_US; Pixel 9 Pro; Build/AP4A.250205.002) gzip",
        os_name: Some("Android"),
        os_version: Some("15"),
        device_make: Some("Google"),
        device_model: Some("Pixel 9 Pro"),
        android_sdk: Some(35),
        origin: None,
    },
    PlayerClient {
        name: "TVHTML5",
        version: "7.20260707.07.00",
        client_id: "7",
        user_agent: "Mozilla/5.0(SMART-TV; Linux; Tizen 4.0.0.2) AppleWebkit/605.1.15 (KHTML, like Gecko) SamsungBrowser/9.2 TV Safari/605.1.15",
        os_name: None,
        os_version: None,
        device_make: None,
        device_model: None,
        android_sdk: None,
        origin: Some("https://www.youtube.com"),
    },
];

fn options(headers: Vec<(String, String)>) -> net::Options {
    net::Options {
        connect_timeout: Duration::from_secs(5),
        timeout: Duration::from_secs(15),
        max_body: 4_194_304,
        https_only: true,
        headers,
        ..Default::default()
    }
}

/// Anonymous session: visitor id is minted lazily and reused (also harvested from responses).
#[derive(Default)]
pub struct Client {
    visitor: Mutex<Option<String>>,
}

impl Client {
    pub fn new() -> Self {
        Self::default()
    }

    fn visitor_data(&self) -> Option<String> {
        if let Some(v) = self.visitor.lock().unwrap().clone() {
            return Some(v);
        }
        let minted = fetch_visitor_data();
        if let Some(v) = &minted {
            *self.visitor.lock().unwrap() = Some(v.clone());
        }
        minted
    }

    fn remember_visitor(&self, response: &Value) {
        if self.visitor.lock().unwrap().is_some() {
            return;
        }
        if let Some(v) = response["responseContext"]["visitorData"].as_str() {
            *self.visitor.lock().unwrap() = Some(v.to_owned());
        }
    }

    fn post_music(&self, endpoint: &str, extra: Value) -> Result<Value, String> {
        self.post_music_q(endpoint, extra, "")
    }

    fn post_music_q(&self, endpoint: &str, extra: Value, query: &str) -> Result<Value, String> {
        let visitor = self.visitor_data();
        let mut headers = vec![
            ("User-Agent".to_owned(), WEB_USER_AGENT.to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("X-Origin".to_owned(), "https://music.youtube.com".to_owned()),
            ("Origin".to_owned(), "https://music.youtube.com".to_owned()),
            ("Referer".to_owned(), "https://music.youtube.com/".to_owned()),
            ("Accept-Language".to_owned(), "pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7".to_owned()),
            ("X-YouTube-Client-Name".to_owned(), WEB_REMIX_CLIENT_ID.to_owned()),
            ("X-YouTube-Client-Version".to_owned(), WEB_REMIX_VERSION.to_owned()),
        ];
        if let Some(v) = &visitor {
            headers.push(("X-Goog-Visitor-Id".to_owned(), v.clone()));
        }
        let mut body = json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": WEB_REMIX_VERSION,
                    "hl": HL,
                    "gl": GL,
                },
                "user": { "lockedSafetyMode": false },
                "request": { "useSsl": true },
            }
        });
        if let Some(v) = &visitor {
            body["context"]["client"]["visitorData"] = json!(v);
        }
        if let Value::Object(extra) = extra {
            body.as_object_mut().expect("object").extend(extra);
        }
        let url = format!("{MUSIC_BASE}/{endpoint}?prettyPrint=false&hl={HL}{query}");
        let response = net::post(&url, &options(headers), &serde_json::to_vec(&body).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        if response.status != 200 {
            return Err(format!("HTTP {}", response.status));
        }
        let value: Value = serde_json::from_slice(&response.body).map_err(|e| e.to_string())?;
        self.remember_visitor(&value);
        Ok(value)
    }

    /// Raw search response (spike debug; `search` parses this).
    pub fn search_response(&self, query: &str) -> Result<Value, String> {
        self.post_music("search", json!({ "query": query }))
    }

    /// Search YouTube Music and parse the song rows.
    pub fn search(&self, query: &str) -> Result<Vec<Track>, String> {
        Ok(parse_search_tracks(&self.search_response(query)?))
    }

    /// One filtered search page (F13): `params` is the type filter (songs/videos/podcasts).
    pub fn search_page(&self, query: &str, params: Option<&str>) -> Result<SearchPage, String> {
        let mut extra = json!({ "query": query });
        if let Some(p) = params {
            extra["params"] = json!(p);
        }
        let response = self.post_music("search", extra)?;
        Ok(SearchPage { tracks: parse_search_tracks(&response), continuation: continuation_token(&response) })
    }

    /// Next page of a filtered search via its continuation token (F13).
    pub fn search_continuation(&self, token: &str) -> Result<SearchPage, String> {
        let enc = url_encode(token);
        let suffix = format!("&ctoken={enc}&continuation={enc}&type=next");
        let response = self.post_music_q("search", json!({ "continuation": token }), &suffix)?;
        Ok(SearchPage { tracks: parse_search_tracks(&response), continuation: continuation_token(&response) })
    }

    /// Podcast shows matching `query` (F13 discovery; NepTune SEARCH_SHOWS params).
    pub fn search_podcast_shows(&self, query: &str) -> Result<Vec<PodcastShowRef>, String> {
        let response = self.post_music("search", json!({ "query": query, "params": FILTER_PODCAST_SHOWS }))?;
        Ok(parse_shows(&response))
    }

    /// Episodes of one podcast show browse page, as playable tracks (F13).
    pub fn podcast_show_episodes(&self, browse_id: &str) -> Result<Vec<Track>, String> {
        let response = self.browse(browse_id, None)?;
        Ok(parse_show_episodes(&response))
    }

    /// Raw browse response (page shapes are parsed by consumers later; F9 keeps the value).
    pub fn browse(&self, browse_id: &str, params: Option<&str>) -> Result<Value, String> {
        let mut extra = json!({ "browseId": browse_id });
        if let Some(params) = params {
            extra["params"] = json!(params);
        }
        self.post_music("browse", extra)
    }

    /// The auto-continuing queue after `video_id` (its RDAMVM radio), as tracks.
    pub fn next(&self, video_id: &str) -> Result<Vec<Track>, String> {
        let response = self.post_music(
            "next",
            json!({ "videoId": video_id, "playlistId": format!("RDAMVM{video_id}"), "isAudioOnly": true }),
        )?;
        Ok(parse_next_tracks(&response))
    }

    fn post_player(&self, client: &PlayerClient, video_id: &str) -> Result<Value, String> {
        let visitor = self.visitor_data();
        let mut headers = client.media_headers();
        headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
        headers.push(("X-YouTube-Client-Name".to_owned(), client.client_id.to_owned()));
        headers.push(("X-YouTube-Client-Version".to_owned(), client.version.to_owned()));
        if let Some(v) = &visitor {
            headers.push(("X-Goog-Visitor-Id".to_owned(), v.clone()));
        }
        let body = json!({
            "context": { "client": client.context_client(visitor.as_deref()) },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let url = format!("{}/player?prettyPrint=false", client.api_base());
        let response = net::post(&url, &options(headers), &serde_json::to_vec(&body).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        if response.status != 200 {
            return Err(format!("HTTP {}", response.status));
        }
        serde_json::from_slice(&response.body).map_err(|e| e.to_string())
    }

    /// Resolve with one specific client identity.
    pub fn resolve_stream_with(&self, video_id: &str, client: &PlayerClient) -> Result<StreamChoice, String> {
        self.post_player(client, video_id).and_then(|r| parse_direct_audio(&r, client))
    }

    /// Resolve a muxed (audio+video) MP4 with one specific client identity (F13 video stage).
    pub fn resolve_video_with(&self, video_id: &str, client: &PlayerClient) -> Result<VideoChoice, String> {
        self.post_player(client, video_id).and_then(|r| parse_direct_video(&r, client))
    }

    /// Walk the direct-URL clients until one answers with a playable muxed video format.
    pub fn resolve_video(&self, video_id: &str) -> Result<VideoChoice, String> {
        let mut errors = Vec::new();
        for client in &PLAYER_CLIENTS {
            match self.resolve_video_with(video_id, client) {
                Ok(choice) => return Ok(choice),
                Err(e) => errors.push(format!("{}: {e}", client.name)),
            }
        }
        Err(errors.join(" · "))
    }

    /// Walk the direct-URL clients until one answers with a playable direct audio format.
    pub fn resolve_stream(&self, video_id: &str) -> Result<StreamChoice, String> {
        let mut errors = Vec::new();
        for client in &PLAYER_CLIENTS {
            match self.resolve_stream_with(video_id, client) {
                Ok(choice) => return Ok(choice),
                Err(e) => errors.push(format!("{}: {e}", client.name)),
            }
        }
        Err(errors.join(" · "))
    }
}

/// Mint an anonymous visitor id from the web player's service-worker bootstrap
/// (anti-hijacking prefix + nested arrays; id found by shape, not by path).
fn fetch_visitor_data() -> Option<String> {
    let opts = options(vec![("User-Agent".to_owned(), WEB_USER_AGENT.to_owned())]);
    let response = net::get("https://www.youtube.com/sw.js_data", &opts).ok()?;
    if response.status != 200 {
        return None;
    }
    let body = String::from_utf8_lossy(&response.body);
    visitor_from_sw_data(&body)
}

fn visitor_from_sw_data(body: &str) -> Option<String> {
    let rest = body.get(5..).unwrap_or(body);
    let json_text = rest.split_once('\n').map_or(rest, |(_, tail)| tail);
    let value: Value = serde_json::from_str(json_text).ok()?;
    find_visitor(&value)
}

fn find_visitor(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if is_visitor_data(s) => Some(s.clone()),
        Value::Array(items) => items.iter().find_map(find_visitor),
        Value::Object(map) => map.values().find_map(find_visitor),
        _ => None,
    }
}

fn is_visitor_data(s: &str) -> bool {
    s.len() >= 42
        && s.starts_with("Cg")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'%' | b'-'))
}

fn parse_duration(text: &str) -> Option<u64> {
    let mut total = 0u64;
    for part in text.trim().split(':') {
        let n: u64 = part.trim().parse().ok()?;
        total = total.checked_mul(60)?.checked_add(n)?;
    }
    Some(total).filter(|&t| t > 0)
}

fn runs_text(value: &Value) -> String {
    match value {
        Value::Array(items) => items.iter().map(runs_text).collect(),
        Value::Object(map) => {
            if let Some(runs) = map.get("runs") {
                return runs_text(runs);
            }
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                return text.to_owned();
            }
            // Wrapper objects (musicResponsiveListItemFlexColumnRenderer etc.): gather every
            // text leaf below — inside a flex column that is exactly the column's text.
            map.values().map(runs_text).collect()
        }
        _ => String::new(),
    }
}

fn find_string(value: &Value, key: &str) -> Option<String> {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(key).and_then(Value::as_str) {
                return Some(found.to_owned());
            }
            map.values().find_map(|v| find_string(v, key))
        }
        Value::Array(items) => items.iter().find_map(|v| find_string(v, key)),
        _ => None,
    }
}

fn thumb_url(item: &Value) -> String {
    fn find_thumbs(value: &Value) -> Option<String> {
        match value {
            Value::Object(map) => {
                if let Some(thumbs) = map.get("thumbnails").and_then(Value::as_array) {
                    if let Some(last) = thumbs.last() {
                        if let Some(url) = last.get("url").and_then(Value::as_str) {
                            return Some(url.to_owned());
                        }
                    }
                }
                map.values().find_map(find_thumbs)
            }
            Value::Array(items) => items.iter().find_map(find_thumbs),
            _ => None,
        }
    }
    find_thumbs(item).unwrap_or_default()
}

/// Search type filters (WEB_REMIX `params`): songs / videos only, never the mixed page (F13).
pub const FILTER_SONGS: &str = "EgWKAQIIAWoKEAkQChAFEAMQBA==";
pub const FILTER_VIDEOS: &str = "EgWKAQIQAWoKEAkQChAFEAMQBA==";
pub const FILTER_PODCAST_SHOWS: &str = "EgWKAQJQAWoKEAkQChAFEAMQBA==";

/// One search page plus the token for the next (F13 pagination).
#[derive(Clone, Debug)]
pub struct SearchPage {
    pub tracks: Vec<Track>,
    pub continuation: Option<String>,
}

/// A podcast show search hit (F13): opens by `browse_id`.
#[derive(Clone, Debug)]
pub struct PodcastShowRef {
    pub browse_id: String,
    pub title: String,
    pub author: String,
    pub thumb: String,
}

fn url_encode(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for b in token.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Next-page token anywhere in a search/browse envelope: `nextContinuationData.continuation`
/// (later pages) or a `continuationCommand.token` (first page tail item).
pub fn continuation_token(response: &Value) -> Option<String> {
    fn walk(value: &Value) -> Option<String> {
        match value {
            Value::Object(map) => {
                if let Some(t) =
                    map.get("nextContinuationData").and_then(|v| v.get("continuation")).and_then(Value::as_str)
                {
                    return Some(t.to_owned());
                }
                if let Some(t) = map.get("continuationCommand").and_then(|v| v.get("token")).and_then(Value::as_str) {
                    return Some(t.to_owned());
                }
                for v in map.values() {
                    if let Some(t) = walk(v) {
                        return Some(t);
                    }
                }
                None
            }
            Value::Array(items) => items.iter().find_map(walk),
            _ => None,
        }
    }
    walk(response)
}

/// Podcast shows from a shows-filtered search (rows whose browse id is an MPSP show).
pub fn parse_shows(response: &Value) -> Vec<PodcastShowRef> {
    fn walk(value: &Value, out: &mut Vec<PodcastShowRef>) {
        match value {
            Value::Object(map) => {
                if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                    let browse_id = item
                        .get("navigationEndpoint")
                        .and_then(|v| v.get("browseEndpoint"))
                        .and_then(|v| v.get("browseId"))
                        .and_then(Value::as_str)
                        .filter(|id| id.starts_with("MPSP"));
                    if let Some(browse_id) = browse_id {
                        let flex = item.get("flexColumns").and_then(Value::as_array);
                        let title = flex.and_then(|f| f.first()).map(runs_text).unwrap_or_default();
                        if !title.trim().is_empty() {
                            let author = flex.and_then(|f| f.get(1)).map(runs_text).unwrap_or_default();
                            let show = PodcastShowRef {
                                browse_id: browse_id.to_owned(),
                                title: title.trim().to_owned(),
                                author: author.trim().to_owned(),
                                thumb: thumb_url(item),
                            };
                            if !out.iter().any(|s| s.browse_id == show.browse_id) {
                                out.push(show);
                            }
                        }
                    }
                    return;
                }
                for v in map.values() {
                    walk(v, out);
                }
            }
            Value::Array(items) => {
                for v in items {
                    walk(v, out);
                }
            }
            _ => {}
        }
    }
    let mut shows = Vec::new();
    walk(response, &mut shows);
    shows
}

/// Show-page episodes (`musicMultiRowListItemRenderer`) as tracks.
pub fn parse_show_episodes(response: &Value) -> Vec<Track> {
    fn show_title(value: &Value) -> String {
        match value {
            Value::Object(map) => {
                if let Some(header) = map.get("musicResponsiveHeaderRenderer") {
                    let title = header.get("title").map(runs_text).unwrap_or_default();
                    if !title.trim().is_empty() {
                        return title;
                    }
                }
                for v in map.values() {
                    let t = show_title(v);
                    if !t.is_empty() {
                        return t;
                    }
                }
                String::new()
            }
            Value::Array(items) => items.iter().map(show_title).find(|t| !t.is_empty()).unwrap_or_default(),
            _ => String::new(),
        }
    }
    fn episode_from(item: &Value, fallback_artist: &str) -> Option<Track> {
        let watch = item.get("onTap").and_then(|v| v.get("watchEndpoint")).or_else(|| {
            item.get("overlay")?
                .get("musicItemThumbnailOverlayRenderer")?
                .get("content")?
                .get("musicPlayButtonRenderer")?
                .get("playNavigationEndpoint")?
                .get("watchEndpoint")
        })?;
        let video_id = watch.get("videoId")?.as_str()?.to_owned();
        let title = item.get("title").map(runs_text).unwrap_or_default();
        if title.trim().is_empty() {
            return None;
        }
        let artist = item
            .get("secondTitle")
            .map(runs_text)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| fallback_artist.to_owned());
        let duration = item
            .get("playbackProgress")
            .and_then(|v| v.get("musicPlaybackProgressRenderer"))
            .and_then(|v| v.get("durationText"))
            .map(runs_text)
            .and_then(|s| parse_duration(s.trim()))
            .or_else(|| {
                item.get("subtitle").map(runs_text).and_then(|s| s.split('·').find_map(|p| parse_duration(p.trim())))
            });
        Some(Track {
            video_id,
            title: title.trim().to_owned(),
            artist,
            duration_secs: duration,
            thumb: thumb_url(item),
            kind: crate::model::KIND_PODCAST,
        })
    }
    fn walk(value: &Value, fallback: &str, out: &mut Vec<Track>) {
        match value {
            Value::Object(map) => {
                if let Some(item) = map.get("musicMultiRowListItemRenderer") {
                    if let Some(track) = episode_from(item, fallback) {
                        if !out.iter().any(|t| t.video_id == track.video_id) {
                            out.push(track);
                        }
                    }
                    return;
                }
                for v in map.values() {
                    walk(v, fallback, out);
                }
            }
            Value::Array(items) => {
                for v in items {
                    walk(v, fallback, out);
                }
            }
            _ => {}
        }
    }
    let fallback = show_title(response);
    let mut tracks = Vec::new();
    walk(response, &fallback, &mut tracks);
    tracks
}

/// Tracks from a WEB_REMIX search response (responsive list items wherever the shelves put them).
pub fn parse_search_tracks(response: &Value) -> Vec<Track> {
    fn walk(value: &Value, out: &mut Vec<Track>) {
        match value {
            Value::Object(map) => {
                if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                    if let Some(track) = track_from_list_item(item) {
                        out.push(track);
                    }
                    return;
                }
                for v in map.values() {
                    walk(v, out);
                }
            }
            Value::Array(items) => {
                for v in items {
                    walk(v, out);
                }
            }
            _ => {}
        }
    }
    let mut tracks = Vec::new();
    walk(response, &mut tracks);
    tracks
}

fn track_from_list_item(item: &Value) -> Option<Track> {
    let video_id = find_string(item, "videoId")?;
    let flex = item.get("flexColumns")?.as_array()?;
    let title = flex.first().map(runs_text).unwrap_or_default().trim().to_owned();
    if title.is_empty() {
        return None;
    }
    let byline = flex.get(1).map(runs_text).unwrap_or_default();
    let mut artist_parts = Vec::new();
    let mut duration = None;
    for part in byline.split('·') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match parse_duration(part) {
            Some(secs) if duration.is_none() && part.contains(':') => duration = Some(secs),
            _ => artist_parts.push(part),
        }
    }
    Some(Track {
        video_id,
        title,
        artist: artist_parts.join(" · "),
        duration_secs: duration,
        thumb: thumb_url(item),
        kind: crate::model::KIND_TRACK,
    })
}

/// Tracks from a watch-next response (playlist panel rows).
pub fn parse_next_tracks(response: &Value) -> Vec<Track> {
    fn walk(value: &Value, out: &mut Vec<Track>) {
        match value {
            Value::Object(map) => {
                if let Some(row) =
                    map.get("playlistPanelVideoRenderer").or_else(|| map.get("playlistPanelVideoWrapperRenderer"))
                {
                    let target = row.get("playlistPanelVideoRenderer").unwrap_or(row);
                    if let Some(video_id) = target.get("videoId").and_then(Value::as_str) {
                        let title = target.get("title").map(runs_text).unwrap_or_default();
                        let artist = target.get("longBylineText").map(runs_text).unwrap_or_default();
                        let length = target.get("lengthText").map(runs_text).unwrap_or_default();
                        out.push(Track {
                            video_id: video_id.to_owned(),
                            title,
                            artist,
                            duration_secs: parse_duration(&length),
                            thumb: thumb_url(target),
                            kind: crate::model::KIND_TRACK,
                        });
                    }
                    return;
                }
                for v in map.values() {
                    walk(v, out);
                }
            }
            Value::Array(items) => {
                for v in items {
                    walk(v, out);
                }
            }
            _ => {}
        }
    }
    let mut tracks = Vec::new();
    walk(response, &mut tracks);
    tracks
}

fn format_score(mime: &str, bitrate_kbps: u64) -> u64 {
    // Opus over AAC at similar rates, then raw bitrate as the tiebreak.
    let base = if mime.contains("opus") {
        300
    } else if mime.contains("mp4") {
        200
    } else {
        100
    };
    base + bitrate_kbps.min(512) / 16
}

/// Best direct (unciphered) audio format of a player response. Ciphered-only or
/// non-OK playability is an error the walk reports per client.
pub fn parse_direct_audio(response: &Value, client: &PlayerClient) -> Result<StreamChoice, String> {
    let status = response["playabilityStatus"]["status"].as_str().unwrap_or("");
    if status != "OK" {
        let reason = response["playabilityStatus"]["reason"].as_str().unwrap_or(status);
        return Err(reason.to_owned());
    }
    let formats = response["streamingData"]["adaptiveFormats"].as_array().cloned().unwrap_or_default();
    let mut best: Option<(u64, StreamChoice)> = None;
    for format in &formats {
        let mime = format["mimeType"].as_str().unwrap_or("");
        if !mime.starts_with("audio/") {
            continue;
        }
        let Some(url) = format["url"].as_str().filter(|u| !u.is_empty()) else { continue };
        let bitrate_kbps = format["bitrate"].as_u64().unwrap_or(0) / 1_000;
        let score = format_score(mime, bitrate_kbps);
        let choice = StreamChoice {
            url: url.to_owned(),
            itag: format["itag"].as_u64().unwrap_or(0),
            mime: mime.to_owned(),
            bitrate_kbps,
            client_name: client.name.to_owned(),
            media_headers: client.media_headers(),
        };
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, choice));
        }
    }
    best.map(|(_, choice)| choice).ok_or_else(|| "sem formato de áudio direto".to_owned())
}

/// A muxed MP4 stream choice for the video stage (F13): one file carries audio+video.
#[derive(Clone, Debug)]
pub struct VideoChoice {
    pub url: String,
    pub itag: u64,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub client_name: String,
    pub media_headers: Vec<(String, String)>,
}

/// Smallest muxed MP4 at most 720p (itag18-class first): frames must decode in real time.
pub fn parse_direct_video(response: &Value, client: &PlayerClient) -> Result<VideoChoice, String> {
    let status = response["playabilityStatus"]["status"].as_str().unwrap_or("");
    if status != "OK" {
        let reason = response["playabilityStatus"]["reason"].as_str().unwrap_or(status);
        return Err(reason.to_owned());
    }
    let formats = response["streamingData"]["formats"].as_array().cloned().unwrap_or_default();
    let mut best: Option<(u32, VideoChoice)> = None;
    for format in &formats {
        let mime = format["mimeType"].as_str().unwrap_or("");
        if !mime.starts_with("video/mp4") {
            continue;
        }
        let Some(url) = format["url"].as_str().filter(|u| !u.is_empty()) else { continue };
        let height = format["height"].as_u64().unwrap_or(0) as u32;
        let score = if height > 0 && height <= 720 { height } else { u32::MAX };
        let choice = VideoChoice {
            url: url.to_owned(),
            itag: format["itag"].as_u64().unwrap_or(0),
            mime: mime.to_owned(),
            width: format["width"].as_u64().unwrap_or(0) as u32,
            height,
            client_name: client.name.to_owned(),
            media_headers: client.media_headers(),
        };
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, choice));
        }
    }
    best.map(|(_, choice)| choice).ok_or_else(|| "sem formato de vídeo muxado".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visitor_shape_and_sw_data() {
        assert!(is_visitor_data(&format!("Cg{}", "A".repeat(40))));
        assert!(!is_visitor_data("CgUVAAIQLg=="));
        assert!(!is_visitor_data("short"));
        assert!(!is_visitor_data("XgUVAAIQLgAAAAAAAAAAAAAAA"));
        let body = ")]}'\n[{\"x\":[\"noise\", \"Cg1234567890abcdefghijklmnopqrstuvwxyzABCD\"]}]";
        assert_eq!(visitor_from_sw_data(body).as_deref(), Some("Cg1234567890abcdefghijklmnopqrstuvwxyzABCD"));
    }

    #[test]
    fn duration_parse() {
        assert_eq!(parse_duration("3:45"), Some(225));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration("45"), Some(45));
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("abc"), None);
    }

    fn list_item(video_id: &str, title: &str, artist: &str, len: &str) -> Value {
        json!({
            "musicResponsiveListItemRenderer": {
                "flexColumns": [
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": title }] } } },
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
                        { "text": artist }, { "text": " · " }, { "text": "Album X" }, { "text": " · " }, { "text": len }
                    ] } } }
                ],
                "navigationEndpoint": { "watchEndpoint": { "videoId": video_id } },
                "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [
                    { "url": "https://img/small.jpg" }, { "url": "https://img/big.jpg" }
                ] } } }
            }
        })
    }

    #[test]
    fn search_parse_shelves() {
        let response = json!({ "contents": { "tabbedSearchResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "sectionListRenderer": { "contents": [
            { "musicShelfRenderer": { "contents": [list_item("dQw4w9WgXcQ", "Never Gonna Give You Up", "Rick Astley", "3:33")] } },
            { "musicShelfRenderer": { "contents": [list_item("abc123", "Song Two", "Artist Two", "0:47")] } }
        ] } } } } ] } } });
        let tracks = parse_search_tracks(&response);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].video_id, "dQw4w9WgXcQ");
        assert_eq!(tracks[0].title, "Never Gonna Give You Up");
        assert_eq!(tracks[0].artist, "Rick Astley · Album X");
        assert_eq!(tracks[0].duration_secs, Some(213));
        assert_eq!(tracks[0].thumb, "https://img/big.jpg");
        assert_eq!(tracks[1].duration_secs, Some(47));
    }

    #[test]
    fn continuation_token_both_envelopes() {
        let page1 = json!({ "contents": { "sectionListRenderer": { "contents": [
            { "musicShelfRenderer": { "contents": [] } },
            { "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": "TOK1" } } } }
        ] } } });
        assert_eq!(continuation_token(&page1).as_deref(), Some("TOK1"));
        let page2 = json!({ "continuationContents": { "sectionListContinuation": {
            "contents": [], "continuations": [{ "nextContinuationData": { "continuation": "TOK2" } }]
        } } });
        assert_eq!(continuation_token(&page2).as_deref(), Some("TOK2"));
        assert_eq!(continuation_token(&json!({ "contents": [] })), None);
    }

    #[test]
    fn shows_parse_only_mpsp_rows() {
        let mut item = list_item("ignored", "My Show", "Some Author", "x");
        item["musicResponsiveListItemRenderer"]["navigationEndpoint"] =
            json!({ "browseEndpoint": { "browseId": "MPSP123" } });
        let response = json!({ "contents": { "sectionListRenderer": { "contents": [
            { "musicShelfRenderer": { "contents": [item, list_item("v2", "Not A Show", "Nope", "1:00")] } }
        ] } } });
        let shows = parse_shows(&response);
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0].browse_id, "MPSP123");
        assert_eq!(shows[0].title, "My Show");
        assert!(shows[0].author.contains("Some Author"));
    }

    #[test]
    fn show_episodes_parse_multiline_rows() {
        let response = json!({
            "header": { "musicResponsiveHeaderRenderer": { "title": { "runs": [{ "text": "The Show" }] } } },
            "contents": [{ "musicMultiRowListItemRenderer": {
                "title": { "runs": [{ "text": "Episode 1" }] },
                "subtitle": { "runs": [{ "text": "1 hour ago" }] },
                "onTap": { "watchEndpoint": { "videoId": "ep000000001" } },
                "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [{ "url": "https://img/p.jpg" }] } } }
            } }]
        });
        let tracks = parse_show_episodes(&response);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].video_id, "ep000000001");
        assert_eq!(tracks[0].title, "Episode 1");
        assert_eq!(tracks[0].artist, "The Show");
        assert_eq!(tracks[0].thumb, "https://img/p.jpg");
    }

    #[test]
    fn next_parse_panel_rows() {
        let response = json!({ "contents": [{ "playlistPanelVideoRenderer": {
            "videoId": "vid1",
            "title": { "runs": [{ "text": "First" }] },
            "longBylineText": { "runs": [{ "text": "Singer" }] },
            "lengthText": { "runs": [{ "text": "2:59" }] }
        } }] });
        let tracks = parse_next_tracks(&response);
        assert_eq!(tracks.len(), 1);
        assert_eq!((tracks[0].video_id.as_str(), tracks[0].duration_secs), ("vid1", Some(179)));
    }

    #[test]
    fn direct_video_prefers_smallest_muxed_mp4() {
        let client = &PLAYER_CLIENTS[0];
        let response = json!({
            "playabilityStatus": { "status": "OK" },
            "streamingData": { "formats": [
                { "itag": 22, "mimeType": "video/mp4; codecs=\"avc1.64001F, mp4a.40.2\"", "width": 1280, "height": 720, "url": "https://googlevideo.example/720" },
                { "itag": 18, "mimeType": "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"", "width": 640, "height": 360, "url": "https://googlevideo.example/360" },
                { "itag": 137, "mimeType": "video/mp4", "width": 1920, "height": 1080, "signatureCipher": "s=x&url=https://y" }
            ] }
        });
        let choice = parse_direct_video(&response, client).unwrap();
        assert_eq!(choice.itag, 18);
        assert_eq!((choice.width, choice.height), (640, 360));
    }

    #[test]
    fn direct_audio_prefers_opus_and_rejects_ciphered() {
        let client = &PLAYER_CLIENTS[0];
        let response = json!({
            "playabilityStatus": { "status": "OK" },
            "streamingData": { "adaptiveFormats": [
                { "itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "bitrate": 128000, "url": "https://googlevideo.example/aac" },
                { "itag": 251, "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 136000, "url": "https://googlevideo.example/opus" },
                { "itag": 137, "mimeType": "video/mp4", "bitrate": 900000, "url": "https://googlevideo.example/video" }
            ] }
        });
        let choice = parse_direct_audio(&response, client).unwrap();
        assert_eq!(choice.itag, 251);
        assert_eq!(choice.client_name, "ANDROID_VR");
        assert_eq!(choice.media_headers[0].0, "User-Agent");

        let ciphered = json!({
            "playabilityStatus": { "status": "OK" },
            "streamingData": { "adaptiveFormats": [
                { "itag": 251, "mimeType": "audio/webm", "signatureCipher": "s=abc&sp=sig&url=https://x" }
            ] }
        });
        assert!(parse_direct_audio(&ciphered, client).is_err());

        let blocked = json!({ "playabilityStatus": { "status": "LOGIN_REQUIRED", "reason": "Sign in to confirm you're not a bot" } });
        assert_eq!(parse_direct_audio(&blocked, client).unwrap_err(), "Sign in to confirm you're not a bot");
    }

    #[test]
    fn track_to_station_slot() {
        let track = Track {
            video_id: "dQw4w9WgXcQ".into(),
            title: "Song".into(),
            artist: "Singer".into(),
            duration_secs: Some(213),
            thumb: "https://img/x.jpg".into(),
            kind: crate::model::KIND_TRACK,
        };
        let station = track.to_station();
        assert_eq!(station.uuid, "dQw4w9WgXcQ");
        assert_eq!(station.url, "dQw4w9WgXcQ");
        assert_eq!(station.name, "Song");
        assert_eq!(station.homepage, "https://music.youtube.com/watch?v=dQw4w9WgXcQ");
    }

    #[test]
    fn player_context_shape() {
        let vr = PLAYER_CLIENTS[0].context_client(Some("visitor123"));
        assert_eq!(vr["clientName"], "ANDROID_VR");
        assert_eq!(vr["androidSdkVersion"], 32);
        assert_eq!(vr["visitorData"], "visitor123");
        let ios = PLAYER_CLIENTS[1].context_client(None);
        assert!(ios.get("androidSdkVersion").is_none());
        assert_eq!(ios["deviceModel"], "iPhone16,2");
    }
}
