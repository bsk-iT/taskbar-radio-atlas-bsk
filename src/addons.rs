//! HTTP audio add-ons (BitChord protocol, F11): a user-configured HTTPS service that resolves
//! a recording to a direct stream, ideally lossless FLAC. No code from the service ever runs
//! here — manifest/search/stream are plain JSON over the guarded `net` layer. Behaviour
//! (protocol shapes, strict same-recording matching) follows the documented contract.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::net;

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub allow_downloads: bool,
    pub defaults: Vec<(String, String)>,
    pub qualities: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: Option<u64>,
    pub codec_hint: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedStream {
    pub url: String,
    pub codec: String,
    pub bits: Option<u32>,
    pub sample_rate: Option<u32>,
}

impl ResolvedStream {
    pub fn is_lossless(&self) -> bool {
        matches!(self.codec.as_str(), "flac" | "alac" | "wav" | "pcm")
    }
    pub fn extension(&self) -> &'static str {
        match self.codec.as_str() {
            "flac" => "flac",
            "alac" | "aac" => "m4a",
            "mp3" => "mp3",
            "opus" => "ogg",
            "wav" | "pcm" => "wav",
            _ => "bin",
        }
    }
    /// "FLAC 16/44.1" style label for the player badge.
    pub fn quality_label(&self) -> String {
        let codec = self.codec.to_uppercase();
        match (self.bits, self.sample_rate) {
            (Some(bits), Some(rate)) => format!("{codec} {bits}/{}", format_rate(rate)),
            (Some(bits), None) => format!("{codec} {bits}-bit"),
            _ => codec,
        }
    }
}

fn format_rate(rate_hz: u32) -> String {
    if rate_hz.is_multiple_of(1000) {
        format!("{}", rate_hz / 1000)
    } else {
        format!("{:.1}", rate_hz as f64 / 1000.0)
    }
}

/// Normalize a user-pasted service root or manifest URL to a base ending in `/`.
/// HTTPS public hosts only: loopback/private targets are refused here (and again by the
/// SSRF guard at connect time), so a local dev addon must be exposed over HTTPS to be used.
pub fn normalize_base(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if hostport.is_empty() || hostport.contains('@') {
        return None;
    }
    let host = if let Some(rest) = hostport.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    let host_lower = host.to_ascii_lowercase();
    if host_lower == "localhost" || host_lower == "::1" || host_lower.starts_with("127.") {
        return None;
    }
    let scheme = "https";
    let mut base = format!("{scheme}://{hostport}{path}");
    for suffix in ["/manifest.json", "manifest.json"] {
        if let Some(stripped) = base.to_ascii_lowercase().strip_suffix(suffix) {
            base = stripped.to_owned();
            break;
        }
    }
    if !base.ends_with('/') {
        base.push('/');
    }
    Some(base)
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

/// One add-on service. Manifest is cached 10 min; a 429 pauses this client for 60 s.
pub struct Client {
    base: String,
    manifest_cache: Mutex<Option<(Instant, Manifest)>>,
    cooldown_until: Mutex<Option<Instant>>,
}

impl Client {
    pub fn new(base: &str) -> Option<Self> {
        normalize_base(base).map(|base| Self {
            base,
            manifest_cache: Mutex::new(None),
            cooldown_until: Mutex::new(None),
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn get_json(&self, url: &str) -> Result<Value, String> {
        if let Some(until) = *self.cooldown_until.lock().unwrap() {
            if Instant::now() < until {
                return Err("cooldown (429)".into());
            }
        }
        let response = net::get(url, &options()).map_err(|e| e.to_string())?;
        if response.status == 429 {
            *self.cooldown_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(60));
            return Err("HTTP 429".into());
        }
        if response.status != 200 {
            return Err(format!("HTTP {}", response.status));
        }
        serde_json::from_slice(&response.body).map_err(|e| e.to_string())
    }

    pub fn manifest(&self) -> Result<Manifest, String> {
        if let Some((at, manifest)) = self.manifest_cache.lock().unwrap().as_ref() {
            if at.elapsed() < Duration::from_secs(600) {
                return Ok(manifest.clone());
            }
        }
        let raw = self.get_json(&format!("{}manifest.json", self.base))?;
        let manifest = parse_manifest(&raw)?;
        *self.manifest_cache.lock().unwrap() = Some((Instant::now(), manifest.clone()));
        Ok(manifest)
    }

    fn params(&self, manifest: &Manifest) -> Vec<(String, String)> {
        let mut params = manifest.defaults.clone();
        params.push(("quality".to_owned(), match_tier("LOSSLESS", &manifest.qualities)));
        params
    }

    fn url_with(&self, path: &str, params: &[(String, String)]) -> String {
        let query = params.iter().map(|(k, v)| format!("{k}={}", crate::api::encode(v))).collect::<Vec<_>>().join("&");
        if query.is_empty() {
            format!("{}{path}", self.base)
        } else {
            format!("{}{path}?{query}", self.base)
        }
    }

    pub fn search(&self, query: &str, manifest: &Manifest) -> Result<Vec<Candidate>, String> {
        let mut params = self.params(manifest);
        params.push(("q".to_owned(), query.to_owned()));
        let raw = self.get_json(&self.url_with("search", &params))?;
        parse_search(&raw)
    }

    pub fn stream(&self, id: &str, manifest: &Manifest) -> Result<ResolvedStream, String> {
        let raw = self.get_json(&self.url_with(&format!("stream/{id}"), &self.params(manifest)))?;
        parse_stream(&raw)
    }
}

/// Negotiate the lossless tier against the manifest's offered quality options.
fn match_tier(tier: &str, options: &[String]) -> String {
    if let Some(exact) = options.iter().find(|o| o.eq_ignore_ascii_case(tier)) {
        return exact.clone();
    }
    const WANT: [&str; 6] = ["lossless", "flac", "hi_res", "hi-res", "hires", "master"];
    options
        .iter()
        .find(|o| WANT.iter().any(|w| o.to_ascii_lowercase().contains(w)))
        .cloned()
        .or_else(|| options.first().cloned())
        .unwrap_or_else(|| tier.to_owned())
}

fn text_of<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

fn parse_manifest(raw: &Value) -> Result<Manifest, String> {
    let id = text_of(raw, "id").trim();
    if id.is_empty() {
        return Err("sem manifesto de addon".into());
    }
    if let Some(resources) = raw.get("resources").and_then(Value::as_array) {
        if !resources.is_empty()
            && !resources.iter().any(|r| r.as_str().is_some_and(|s| s.eq_ignore_ascii_case("search")))
        {
            return Err("addon sem suporte a busca".into());
        }
    }
    let flag = |key: &str| match raw.get(key) {
        Some(v) if v.as_bool() == Some(true) => Some(true),
        Some(v) if v.as_bool() == Some(false) => Some(false),
        Some(v) if v.as_str() == Some("true") => Some(true),
        Some(v) if v.as_str() == Some("false") => Some(false),
        _ => None,
    };
    let mut defaults = Vec::new();
    let mut qualities = Vec::new();
    if let Some(settings) = raw.get("settings").and_then(Value::as_array) {
        for setting in settings.iter().take(32) {
            let key = text_of(setting, "key").trim().to_owned();
            if key.is_empty() {
                continue;
            }
            if let Some(def) = setting.get("default") {
                let value = match def {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                };
                if let Some(value) = value.filter(|v| v.len() <= 500) {
                    defaults.push((key.clone(), value));
                }
            }
            if key == "quality" {
                if let Some(opts) = setting.get("options").and_then(Value::as_array) {
                    for opt in opts.iter().take(32) {
                        let value = match opt.get("value") {
                            Some(Value::String(s)) => Some(s.clone()),
                            Some(Value::Number(n)) => Some(n.to_string()),
                            _ => None,
                        };
                        if let Some(value) = value {
                            qualities.push(value);
                        }
                    }
                }
            }
        }
    }
    Ok(Manifest {
        id: id.to_owned(),
        name: {
            let name = text_of(raw, "name").trim();
            if name.is_empty() {
                id.to_owned()
            } else {
                name.to_owned()
            }
        },
        allow_downloads: flag("allowDownloads").unwrap_or(true),
        defaults,
        qualities,
    })
}

fn parse_search(raw: &Value) -> Result<Vec<Candidate>, String> {
    let rows = raw.get("tracks").and_then(Value::as_array).ok_or("resposta de busca inválida")?;
    Ok(rows
        .iter()
        .take(100)
        .filter_map(|row| {
            let id = text_of(row, "id");
            let title = text_of(row, "title");
            if id.is_empty() || id.len() > 1000 || title.is_empty() {
                return None;
            }
            let duration_secs = row
                .get("duration")
                .and_then(Value::as_f64)
                .filter(|d| d.is_finite() && (0.0..86_400.0).contains(d))
                .map(|d| d.round() as u64);
            Some(Candidate {
                id: id.to_owned(),
                title: title.chars().take(500).collect(),
                artist: text_of(row, "artist").chars().take(500).collect(),
                duration_secs,
                codec_hint: text_of(row, "format").to_owned(),
            })
        })
        .collect())
}

const AUDIO_CODECS: [&str; 7] = ["flac", "alac", "wav", "pcm", "aac", "mp3", "opus"];

/// The number immediately before `needle` ("24-bit" → 24.0, "96khz" → 96.0).
fn extract_number_before(text: &str, needle: &str) -> Option<f64> {
    let pos = text.find(needle)?;
    let before = &text[..pos];
    let digits: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse().ok()
}

fn normalized_codec(value: &str) -> String {
    let value = value.trim().to_ascii_lowercase();
    let value = value.split(';').next().unwrap_or("").trim();
    let value = value.strip_prefix("audio/").unwrap_or(value);
    let value = value.strip_prefix("x-").unwrap_or(value);
    if value == "mpeg" {
        "mp3".to_owned()
    } else {
        value.to_owned()
    }
}

fn parse_stream(raw: &Value) -> Result<ResolvedStream, String> {
    if !text_of(raw, "error").is_empty() {
        return Err("addon não resolveu esta faixa".into());
    }
    if let Some(enc) = raw.get("encrypted") {
        let flag = match enc {
            Value::Bool(b) => *b,
            Value::String(s) => !matches!(s.to_ascii_lowercase().as_str(), "false" | "none" | "" | "0"),
            Value::Null => false,
            _ => true,
        };
        if flag {
            return Err("stream criptografado não suportado".into());
        }
    }
    let url = text_of(raw, "url");
    let base = normalize_base(url).ok_or("URL de áudio inválida")?;
    let _ = base;
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    if path.ends_with(".m3u8") || path.ends_with(".mpd") {
        return Err("stream segmentado (HLS/DASH) não suportado ainda".into());
    }
    // Codec hint: explicit fields, then container/format, then file extension, then quality label.
    let mut codec = normalized_codec(text_of(raw, "codec"));
    if codec.is_empty() {
        codec = normalized_codec(text_of(raw, "fileCodec"));
    }
    for key in ["container", "format", "mimeType"] {
        if codec.is_empty() {
            let hint = normalized_codec(text_of(raw, key));
            if AUDIO_CODECS.contains(&hint.as_str()) {
                codec = hint;
            }
        }
    }
    if codec.is_empty() {
        if let Some(ext) = path.rsplit('.').next() {
            if AUDIO_CODECS.contains(&ext) {
                codec = ext.to_owned();
            }
        }
    }
    if codec.is_empty() {
        let label = ["quality", "streamQuality", "audioQuality", "format"]
            .iter()
            .map(|k| text_of(raw, k))
            .collect::<String>()
            .to_ascii_lowercase();
        if label.contains("flac") || label.contains("lossless") {
            codec = "flac".into();
        } else if label.contains("alac") {
            codec = "alac".into();
        }
    }
    if !AUDIO_CODECS.contains(&codec.as_str()) {
        return Err("codec de áudio não suportado".into());
    }
    let number = |key: &str| raw.get(key).and_then(Value::as_f64).filter(|n| n.is_finite() && *n > 0.0);
    // Quality labels often carry the numbers ("FLAC 24-bit/96kHz") when fields are absent.
    let label = ["format", "quality", "streamQuality", "audioQuality"]
        .iter()
        .map(|k| text_of(raw, k))
        .collect::<String>()
        .to_ascii_lowercase();
    let bits = number("bitDepth")
        .map(|n| n as u32)
        .filter(|b| (8..=32).contains(b))
        .or_else(|| {
            extract_number_before(&label, "-bit").or_else(|| extract_number_before(&label, " bit")).map(|n| n as u32)
        })
        .filter(|b| (8..=32).contains(b));
    let sample_rate = number("sampleRate")
        .map(|n| if n < 1000.0 { (n * 1000.0) as u32 } else { n as u32 })
        .filter(|r| (8_000..=768_000).contains(r))
        .or_else(|| extract_number_before(&label, "khz").map(|n| (n * 1000.0) as u32))
        .filter(|r| (8_000..=768_000).contains(r));
    Ok(ResolvedStream { url: url.to_owned(), codec, bits, sample_rate })
}

// ── Same-recording matching (simplified TrackMatcher) ─────────────────────────

/// Accent-folded lowercase words: NFD would need decomposition tables; Latin-1 letters map here.
fn normalize(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            'à'..='å' | 'À'..='Å' => vec!['a'],
            'è'..='ë' | 'È'..='Ë' => vec!['e'],
            'ì'..='ï' | 'Ì'..='Ï' => vec!['i'],
            'ò'..='ö' | 'Ò'..='Ö' => vec!['o'],
            'ù'..='ü' | 'Ù'..='Ü' => vec!['u'],
            'ñ' | 'Ñ' => vec!['n'],
            'ç' | 'Ç' => vec!['c'],
            _ => c.to_lowercase().collect(),
        })
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

const VERSION_WORDS: [&str; 10] =
    ["live", "remix", "acoustic", "sped", "nightcore", "instrumental", "karaoke", "reverb", "slowed", "8d"];

struct TitleParts {
    words: Vec<String>,
    versions: Vec<String>,
}

/// Split a title into identity words (outside brackets) and version markers (inside brackets
/// or trailing version words): versions must agree in both directions.
fn title_parts(title: &str) -> TitleParts {
    let mut words = Vec::new();
    let mut versions = Vec::new();
    let mut in_bracket = false;
    // Walk the raw title so bracket grouping survives normalization.
    for chunk in title.split(['(', '[', ')', ']']) {
        let in_b = in_bracket;
        for token in normalize(chunk).split_whitespace() {
            if (in_b && VERSION_WORDS.contains(&token)) || (!in_b && VERSION_WORDS.contains(&token)) {
                if !versions.iter().any(|v| v == token) {
                    versions.push(token.to_owned());
                }
            } else if !in_b {
                words.push(token.to_owned());
            }
        }
        in_bracket = !in_bracket;
    }
    TitleParts { words, versions }
}

fn artist_names(credit: &str) -> Vec<String> {
    let mut names = Vec::new();
    for part in credit.split([',', '&', ';']) {
        for piece in part.split(" feat. ").flat_map(|p| p.split(" ft. ")) {
            let name = normalize(piece);
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

fn primary_artist(credit: &str) -> String {
    artist_names(credit).into_iter().next().unwrap_or_default()
}

/// Search queries for an addon catalogue, best first: "{title} {artist}", then bare title.
pub fn queries(title: &str, artist: &str) -> Vec<String> {
    let parts = title_parts(title);
    let core = format!("{} {}", parts.words.join(" "), parts.versions.join(" ")).trim().to_owned();
    if core.is_empty() {
        return Vec::new();
    }
    let primary = primary_artist(artist);
    let mut out = Vec::new();
    if !primary.is_empty() {
        out.push(format!("{core} {primary}"));
    }
    out.push(core);
    out.dedup();
    out
}

/// Score a candidate against the target recording. `None` = different recording.
pub fn match_score(title: &str, artist: &str, duration_secs: Option<u64>, candidate: &Candidate) -> Option<i32> {
    let (want, got) = (title_parts(title), title_parts(&candidate.title));
    if want.words != got.words || want.versions != got.versions {
        return None;
    }
    let (want_artists, got_artists) = (artist_names(artist), artist_names(&candidate.artist));
    let mut score = 100;
    if !want_artists.is_empty() {
        // A named target credit must be answered: shared artist, primary-artist echo, or reject.
        if got_artists.is_empty() {
            return None;
        }
        if want_artists.iter().any(|w| got_artists.contains(w)) {
            score += 30;
        } else if primary_artist(artist) == primary_artist(&candidate.artist) {
            score += 10;
        } else {
            return None;
        }
    }
    if let (Some(want_d), Some(got_d)) = (duration_secs, candidate.duration_secs) {
        let diff = want_d.abs_diff(got_d);
        if diff > 10 {
            return None;
        }
        score += (10 - diff as i32).max(0) * 2;
    }
    Some(score)
}

/// Best matching candidate across one search page.
pub fn best_match(title: &str, artist: &str, duration_secs: Option<u64>, rows: &[Candidate]) -> Option<Candidate> {
    rows.iter()
        .filter_map(|row| match_score(title, artist, duration_secs, row).map(|s| (s, row)))
        .max_by_key(|(s, _)| *s)
        .map(|(_, row)| row.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn base_normalization_rules() {
        assert_eq!(normalize_base("https://addon.example").as_deref(), Some("https://addon.example/"));
        assert_eq!(normalize_base("https://addon.example/manifest.json").as_deref(), Some("https://addon.example/"));
        assert_eq!(normalize_base("http://127.0.0.1:8787"), None);
        assert_eq!(normalize_base("https://127.0.0.1:8787"), None);
        assert_eq!(normalize_base("https://localhost:8787"), None);
        assert_eq!(normalize_base("https://LOCALHOST:8787"), None);
        assert_eq!(normalize_base("https://[::1]:8787"), None);
        assert_eq!(normalize_base("http://addon.example"), None);
        assert_eq!(normalize_base("https://user:pw@addon.example"), None);
        assert_eq!(normalize_base("ftp://addon.example"), None);
    }

    #[test]
    fn manifest_search_stream_parse() {
        let manifest = parse_manifest(&json!({
            "id":"demo","name":"Demo","version":"1","allowDownloads":true,
            "settings":[{"key":"quality","default":"high","options":[{"value":"lossy"},{"value":"lossless"}]}]
        }))
        .unwrap();
        assert_eq!(manifest.name, "Demo");
        assert_eq!(manifest.qualities, vec!["lossy", "lossless"]);
        assert_eq!(match_tier("LOSSLESS", &manifest.qualities), "lossless");

        let rows = parse_search(&json!({"tracks":[
            {"id":"1","title":"Song","artist":"Singer","duration":213.4,"format":"FLAC"},
            {"id":"","title":"NoId"}
        ]}))
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].duration_secs, Some(213));

        let stream = parse_stream(&json!({"url":"https://cdn.example/x.flac","format":"FLAC 24-bit/96kHz"})).unwrap();
        assert!(stream.is_lossless());
        assert_eq!(stream.bits, Some(24));
        assert_eq!(stream.sample_rate, Some(96_000));
        assert_eq!(stream.quality_label(), "FLAC 24/96");
        assert!(parse_stream(&json!({"url":"https://x/y.m3u8","format":"hls"})).is_err());
        assert!(parse_stream(&json!({"error":"nope"})).is_err());
    }

    #[test]
    fn matcher_identity_rules() {
        let cand = |title: &str, artist: &str, secs: u64| Candidate {
            id: "1".into(),
            title: title.into(),
            artist: artist.into(),
            duration_secs: Some(secs),
            codec_hint: String::new(),
        };
        // Same recording under catalogue packaging.
        assert!(match_score("Song (2009 Remaster)", "Singer", Some(213), &cand("Song", "Singer", 213)).is_some());
        // Different take: versions must agree both ways.
        assert!(match_score("Song (Live)", "Singer", Some(213), &cand("Song", "Singer", 213)).is_none());
        assert!(match_score("Song", "Singer", Some(213), &cand("Song (Live)", "Singer", 213)).is_none());
        // Shared credit required when both name artists.
        assert!(match_score("Song", "Singer feat. Guest", Some(213), &cand("Song", "Guest", 213)).is_some());
        assert!(match_score("Song", "Singer", Some(213), &cand("Song", "Stranger", 213)).is_none());
        assert!(match_score("Song", "Singer", Some(213), &cand("Song", "", 213)).is_none());
        // Runtime far off rules out.
        assert!(match_score("Song", "Singer", Some(213), &cand("Song", "Singer", 300)).is_none());
        assert!(match_score("Song", "Singer", Some(213), &cand("Song", "Singer", 220)).is_some());
        assert_eq!(queries("Song (Live)", "Singer feat. Guest"), vec!["song live singer", "song live"]);
    }
}
