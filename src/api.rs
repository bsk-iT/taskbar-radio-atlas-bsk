//! Radio Browser requests and disk cache.
use crate::{geo, model::Station, net};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::ToSocketAddrs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_BODY: usize = 4_194_304;
const TTL: Duration = Duration::from_secs(86_400);
const FALLBACK: &str = "https://all.api.radio-browser.info";

#[derive(Clone, Debug)]
pub struct Client {
    cache_dir: PathBuf,
    /// Background cache refreshes; a short-lived caller (the CLI) waits for them before exiting.
    refreshes: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Client {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self { cache_dir: cache_dir.into(), refreshes: Arc::default() }
    }
    /// Blocks until every background refresh started by this client (and its clones) ends.
    pub fn wait_for_refreshes(&self) {
        let handles = std::mem::take(&mut *self.refreshes.lock().unwrap_or_else(|e| e.into_inner()));
        for handle in handles {
            let _ = handle.join();
        }
    }
    pub fn world_cache_path(&self) -> PathBuf {
        self.cache_dir.join("world.json")
    }
    pub fn country_cache_path(&self, code: &str) -> PathBuf {
        self.cache_dir.join("countries").join(format!("{code}.json"))
    }
    pub fn world(&self) -> Result<Vec<Station>, String> {
        let path = self.world_cache_path();
        if let Some((rows, stale)) = read_cache(&path, None) {
            if stale {
                self.refresh_background(None);
            }
            return Ok(rows);
        }
        self.refresh(None, None)
    }
    pub fn country(&self, code: &str) -> Result<Vec<Station>, String> {
        if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err("Country code must contain two letters".into());
        }
        let code = code.to_ascii_uppercase();
        if let Some((rows, stale)) = read_cache(&self.country_cache_path(&code), Some(&code)) {
            if stale {
                self.refresh_background(Some(code));
            }
            return Ok(rows);
        }
        if let Some((world, _)) = read_cache(&self.world_cache_path(), None) {
            let rows = country_from_world(world, &code);
            if !rows.is_empty() {
                self.refresh_background(Some(code));
                return Ok(rows);
            }
        }
        self.refresh(Some(&code), None)
    }
    /// The per-country cache as last written, fresh or stale, without any request: the window
    /// re-reads it when a background refresh rewrites it (RadioAtlas.qml countryCacheFile).
    pub fn cached_country(&self, code: &str) -> Option<Vec<Station>> {
        read_cache(&self.country_cache_path(code), Some(code)).map(|(rows, _)| rows)
    }
    pub fn world_more(&self) -> Result<Vec<Station>, String> {
        self.fetch(&endpoint_random(500), 500, None).map(normalize)
    }
    /// Random mappable stations, preferring ones not in `excluded` (the caller passes recent
    /// history plus any requested ids, as radio-fetch:433-455 merges them).
    pub fn random(&self, excluded: &[&str]) -> Result<Vec<Station>, String> {
        let rows = normalize(self.fetch(&endpoint_random(60), 60, None)?);
        let mut rows = random_selection(rows, excluded);
        shuffle(&mut rows);
        Ok(rows)
    }
    pub fn resolve(&self, ids: &str) -> Result<Vec<Station>, String> {
        if ids.len() > 4096 || !ids.split(',').all(valid_uuid) {
            return Err("Invalid station ids".into());
        }
        self.fetch(&endpoint_resolve(ids), ids.split(',').count(), None).map(normalize)
    }
    pub fn search(&self, query: &str) -> Result<Vec<Station>, String> {
        if query.trim().is_empty() {
            return Err("Search text is empty".into());
        }
        if query.chars().count() > 128 {
            return Err("Search text is too long".into());
        }
        let (key, value) = geo::search_country_code(query).map_or(("country", query), |code| ("countrycode", code));
        let urls = [endpoint_search("name", query), endpoint_search(key, value), endpoint_search("tag", query)];
        let bases = discover();
        std::thread::scope(|scope| {
            let jobs: Vec<_> = urls
                .iter()
                .map(|url| {
                    let bases = &bases;
                    scope.spawn(move || request(bases, url, 80, None))
                })
                .collect();
            let groups = jobs
                .into_iter()
                .map(|job| {
                    job.join()
                        .map_err(|_| "Station service is unavailable")?
                        .map_err(|_| "Station service is unavailable")
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(merge_search(groups))
        })
    }
    pub fn click(&self, uuid: &str) {
        if !valid_uuid(uuid) {
            return;
        }
        let url = format!("{FALLBACK}/json/url/{uuid}");
        std::thread::spawn(move || {
            let _ = net::get(&url, &options(Duration::from_secs(4)));
        });
    }
    /// F7: vote a station up in the directory (fire-and-forget, like `click`).
    pub fn vote(&self, uuid: &str) {
        if !valid_uuid(uuid) {
            return;
        }
        let url = format!("{FALLBACK}/json/vote/{uuid}");
        std::thread::spawn(move || {
            let _ = net::get(&url, &options(Duration::from_secs(4)));
        });
    }
    /// Most played (default) or most voted stations right now.
    pub fn top(&self, order: &str, limit: usize) -> Result<Vec<Station>, String> {
        if !matches!(order, "clickcount" | "votes") {
            return Err("Invalid order".into());
        }
        let limit = limit.clamp(1, 500);
        self.fetch(&endpoint_top(order, limit), limit, None).map(normalize)
    }
    /// Genre/tag counts for the browse list.
    pub fn tags(&self) -> Result<Vec<TagCount>, String> {
        self.fetch("/json/tags?order=stationcount&reverse=true&hidebroken=true&limit=100", 100, None)
            .map(|rows| parse_tag_counts(&rows))
    }
    /// Language counts for the browse list.
    pub fn languages(&self) -> Result<Vec<TagCount>, String> {
        self.fetch("/json/languages?order=stationcount&reverse=true&hidebroken=true&limit=100", 100, None)
            .map(|rows| parse_tag_counts(&rows))
    }
    /// Stations carrying one tag, most clicked first.
    pub fn by_tag(&self, tag: &str) -> Result<Vec<Station>, String> {
        self.fetch(&endpoint_search_limit("tag", tag, 80), 80, None).map(normalize)
    }
    /// Stations broadcasting in one language, most clicked first.
    pub fn by_language(&self, language: &str) -> Result<Vec<Station>, String> {
        self.fetch(&endpoint_search_limit("language", language, 80), 80, None).map(normalize)
    }
    /// Stations sharing the first tag of `station` (the "more like this" list and the
    /// reconnect fallback source). Empty when the station has no usable tag.
    pub fn more_like(&self, station: &Station) -> Result<Vec<Station>, String> {
        let tag = station.tags.split(',').map(str::trim).find(|t| !t.is_empty()).unwrap_or("");
        if tag.is_empty() {
            return Ok(Vec::new());
        }
        self.by_tag(tag).map(|rows| rows.into_iter().filter(|s| s.uuid != station.uuid).collect())
    }
    fn fetch(&self, endpoint: &str, max: usize, deadline: Option<Instant>) -> Result<Vec<Value>, String> {
        request(&discover(), endpoint, max, deadline)
    }
    fn refresh(&self, code: Option<&str>, deadline: Option<Instant>) -> Result<Vec<Station>, String> {
        let (path, endpoint, max) = match code {
            Some(code) => (self.country_cache_path(code), endpoint_country(code), 25),
            None => (self.world_cache_path(), endpoint_world(), 500),
        };
        let rows = normalize(self.fetch(&endpoint, max, deadline)?);
        if let Some(code) = code {
            if rows.iter().any(|row| row.country_code != code) {
                return Err("Invalid country station data".into());
            }
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err("Refresh deadline exceeded".into());
        }
        write_cache(&path, &rows).map_err(|e| e.to_string())?;
        Ok(rows)
    }
    fn refresh_background(&self, code: Option<String>) {
        let client = self.clone();
        let handle = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(90);
            let path = code.as_deref().map_or_else(|| client.world_cache_path(), |c| client.country_cache_path(c));
            if let Some(_lock) = RefreshLock::acquire(&path.with_extension("lock")) {
                let _ = client.refresh(code.as_deref(), Some(deadline));
            }
        });
        self.refreshes.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
    }
}

fn valid_uuid(s: &str) -> bool {
    s.len() >= 20 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}
pub(crate) fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}
fn query(path: &str, params: &[(&str, &str)]) -> String {
    let mut result = path.to_owned();
    for (i, (k, v)) in params.iter().enumerate() {
        result.push(if i == 0 { '?' } else { '&' });
        result.push_str(&encode(k));
        result.push('=');
        result.push_str(&encode(v));
    }
    result
}
fn endpoint_world() -> String {
    query(
        "/json/stations/search",
        &[
            ("has_geo_info", "true"),
            ("hidebroken", "true"),
            ("order", "clickcount"),
            ("reverse", "true"),
            ("limit", "500"),
        ],
    )
}
fn endpoint_country(code: &str) -> String {
    query(
        &format!("/json/stations/bycountrycodeexact/{}", encode(code)),
        &[("hidebroken", "true"), ("order", "clickcount"), ("reverse", "true"), ("limit", "25")],
    )
}
#[derive(Clone, Debug, PartialEq)]
pub struct TagCount {
    pub name: String,
    pub count: u64,
}

fn parse_tag_counts(rows: &[Value]) -> Vec<TagCount> {
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for row in rows {
        let name = text(row, "name", 120, false);
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        result.push(TagCount { name, count: number(row, "stationcount").unwrap_or(0.0) as u64 });
    }
    result
}

fn endpoint_top(order: &str, limit: usize) -> String {
    query(
        "/json/stations/search",
        &[("hidebroken", "true"), ("order", order), ("reverse", "true"), ("limit", &limit.to_string())],
    )
}

fn endpoint_search_limit(key: &str, value: &str, limit: usize) -> String {
    query(
        "/json/stations/search",
        &[
            (key, value),
            ("hidebroken", "true"),
            ("order", "clickcount"),
            ("reverse", "true"),
            ("limit", &limit.to_string()),
        ],
    )
}

fn endpoint_search(key: &str, value: &str) -> String {
    query(
        "/json/stations/search",
        &[(key, value), ("hidebroken", "true"), ("order", "clickcount"), ("reverse", "true"), ("limit", "80")],
    )
}
fn endpoint_random(limit: usize) -> String {
    query("/json/stations/search", &[("hidebroken", "true"), ("order", "random"), ("limit", &limit.to_string())])
}
/// radio-fetch:184-192: keep stations the globe can place; drop excluded ids unless that
/// leaves nothing, so random tuning still works when every result was played recently.
fn random_selection(rows: Vec<Station>, excluded: &[&str]) -> Vec<Station> {
    let mappable: Vec<Station> = rows
        .into_iter()
        .filter(|row| {
            (row.latitude.is_some() && row.longitude.is_some())
                || (row.country_code.len() == 2 && row.country_code.bytes().all(|b| b.is_ascii_uppercase()))
        })
        .collect();
    let fresh: Vec<Station> = mappable.iter().filter(|row| !excluded.contains(&row.uuid.as_str())).cloned().collect();
    if fresh.is_empty() {
        mappable
    } else {
        fresh
    }
}
fn endpoint_resolve(ids: &str) -> String {
    query("/json/stations/byuuid", &[("uuids", ids)])
}
fn mirror_name(name: &str) -> bool {
    name.strip_suffix(".api.radio-browser.info").is_some_and(|prefix| {
        !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    })
}
fn shuffle<T>(values: &mut [T]) {
    let mut seed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64 | 1;
    for i in (1..values.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        values.swap(i, (seed as usize) % (i + 1));
    }
}
fn discover() -> Vec<String> {
    use windows::Win32::Networking::WinSock::{
        GetNameInfoW, AF_INET, IN_ADDR, IN_ADDR_0, NI_NAMEREQD, SOCKADDR, SOCKADDR_IN,
    };
    let mut bases = Vec::new();
    let mut ips = HashSet::new();
    if let Ok(addresses) = ("all.api.radio-browser.info", 443).to_socket_addrs() {
        for addr in addresses {
            if let std::net::IpAddr::V4(ip) = addr.ip() {
                if !ips.insert(ip) {
                    continue;
                }
                let socket = SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(ip.octets()) } },
                    ..Default::default()
                };
                let mut host = [0u16; 1025];
                let status = unsafe {
                    GetNameInfoW(
                        (&socket as *const SOCKADDR_IN).cast::<SOCKADDR>(),
                        windows::Win32::Networking::WinSock::socklen_t(std::mem::size_of::<SOCKADDR_IN>() as i32),
                        Some(&mut host),
                        None,
                        NI_NAMEREQD as i32,
                    )
                };
                if status == 0 {
                    let end = host.iter().position(|&c| c == 0).unwrap_or(host.len());
                    let name = String::from_utf16_lossy(&host[..end]);
                    if mirror_name(&name) {
                        let base = format!("https://{name}");
                        if !bases.contains(&base) {
                            bases.push(base);
                        }
                    }
                }
            }
        }
    }
    shuffle(&mut bases);
    if bases.is_empty() {
        bases.push(FALLBACK.into());
    }
    bases
}
fn options(timeout: Duration) -> net::Options {
    net::Options {
        connect_timeout: Duration::from_secs(4).min(timeout),
        timeout,
        max_body: MAX_BODY,
        https_only: true,
        headers: Vec::new(),
        ..Default::default()
    }
}
fn array(body: &[u8], max: usize) -> Result<Vec<Value>, String> {
    let value: Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    match value {
        Value::Array(rows) if rows.len() <= max => Ok(rows),
        _ => Err("Invalid station data".into()),
    }
}
fn request(bases: &[String], endpoint: &str, max: usize, deadline: Option<Instant>) -> Result<Vec<Value>, String> {
    let budget = Duration::from_secs(if max >= 500 { 45 } else { 12 });
    let mut error = "Station service is unavailable".to_string();
    for base in bases {
        let end = deadline.map_or(Instant::now() + budget, |d| d.min(Instant::now() + budget));
        for _ in 0..4 {
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match net::get(&format!("{base}{endpoint}"), &options(remaining)) {
                Ok(response) if (200..300).contains(&response.status) => match array(&response.body, max) {
                    Ok(rows) => return Ok(rows),
                    Err(e) => error = e,
                },
                Ok(response) => error = format!("HTTP {}", response.status),
                Err(e) => error = e.to_string(),
            }
        }
    }
    Err(error)
}
fn text(row: &Value, field: &str, limit: usize, compact: bool) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in row.get(field).and_then(Value::as_str).unwrap_or("").chars() {
        if compact && matches!(c, '\r' | '\n' | '\t') {
            continue;
        }
        let c = if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c };
        if !compact && c == ' ' && space {
            continue;
        }
        if out.chars().count() == limit {
            break;
        }
        out.push(c);
        space = c == ' ';
    }
    out
}
fn number(row: &Value, field: &str) -> Option<f64> {
    let v = row.get(field)?;
    let n = v.as_f64().or_else(|| v.as_str()?.parse().ok())?;
    n.is_finite().then_some(n)
}
fn normalize(rows: Vec<Value>) -> Vec<Station> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for row in rows.into_iter().take(500) {
        let uuid = text(&row, "stationuuid", 64, true);
        let mut url = text(&row, "url_resolved", 2048, true);
        if url.is_empty() {
            url = text(&row, "url", 2048, true);
        }
        let lower = url.to_ascii_lowercase();
        let latitude = number(&row, "geo_lat");
        let longitude = number(&row, "geo_long");
        if uuid.is_empty()
            || !(lower.starts_with("http://") || lower.starts_with("https://"))
            || latitude.is_some_and(|n| !(-90.0..=90.0).contains(&n))
            || longitude.is_some_and(|n| !(-180.0..=180.0).contains(&n))
            || !seen.insert(uuid.clone())
        {
            continue;
        }
        let name = text(&row, "name", 160, false);
        result.push(Station {
            uuid,
            name: if name.is_empty() { "Unknown station".into() } else { name },
            url,
            homepage: text(&row, "homepage", 2048, true),
            favicon: text(&row, "favicon", 2048, true),
            country: text(&row, "country", 100, false),
            country_code: text(&row, "countrycode", 2, false).to_ascii_uppercase(),
            state: text(&row, "state", 100, false),
            language: text(&row, "language", 120, false),
            tags: text(&row, "tags", 500, false),
            codec: text(&row, "codec", 32, false),
            bitrate: number(&row, "bitrate").unwrap_or(0.0),
            votes: number(&row, "votes").unwrap_or(0.0),
            clicks: number(&row, "clickcount").unwrap_or(0.0),
            latitude,
            longitude,
            estimated_location: false,
        });
    }
    result
}
fn read_cache(path: &Path, code: Option<&str>) -> Option<(Vec<Station>, bool)> {
    let file = fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if metadata.len() == 0 || metadata.len() > MAX_BODY as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BODY as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > MAX_BODY {
        return None;
    }
    let values = array(&bytes, if code.is_some() { 25 } else { 500 }).ok()?;
    if code.is_none() && values.is_empty() {
        return None;
    }
    if let Some(code) = code {
        if values.iter().any(|v| v.get("countryCode").and_then(Value::as_str).unwrap_or("") != code) {
            return None;
        }
    }
    let rows = serde_json::from_value(Value::Array(values)).ok()?;
    // A modification time in the future counts as fresh, like `find -mmin -1440` (radio-fetch:273).
    let stale = metadata
        .modified()
        .map_or(true, |modified| SystemTime::now().duration_since(modified).is_ok_and(|age| age >= TTL));
    Some((rows, stale))
}
fn country_from_world(rows: Vec<Station>, code: &str) -> Vec<Station> {
    rows.into_iter().filter(|row| row.country_code == code).take(100).collect()
}
fn write_cache(path: &Path, rows: &[Station]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| io::Error::other("invalid cache path"))?;
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec(rows)?;
    let mut attempt = 0u32;
    loop {
        let temp = parent.join(format!(
            ".radio-{}-{}-{attempt}.tmp",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(mut file) => {
                let result = file.write_all(&bytes).and_then(|()| {
                    drop(file);
                    fs::rename(&temp, path)
                });
                if result.is_err() {
                    let _ = fs::remove_file(&temp);
                }
                return result;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}
// OS locks release on process exit; the persistent lock file is safe to reuse.
struct RefreshLock {
    _file: fs::File,
}
impl RefreshLock {
    fn acquire(path: &Path) -> Option<Self> {
        fs::create_dir_all(path.parent()?).ok()?;
        let file = OpenOptions::new().write(true).create(true).truncate(false).open(path).ok()?;
        file.try_lock().ok()?;
        Some(Self { _file: file })
    }
}

fn merge_search(groups: Vec<Vec<Value>>) -> Vec<Station> {
    normalize(groups.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn random_prefers_unplayed_mappable_stations() {
        let row = |uuid: &str, lat: Option<f64>, code: &str| Station {
            uuid: uuid.into(),
            latitude: lat,
            longitude: lat,
            country_code: code.into(),
            ..Station::default()
        };
        let rows = vec![row("played", Some(1.0), ""), row("fresh", None, "BR"), row("nowhere", None, "")];
        let uuids = |rows: Vec<Station>| rows.into_iter().map(|r| r.uuid).collect::<Vec<_>>();
        assert_eq!(uuids(random_selection(rows.clone(), &["played"])), ["fresh"]);
        assert_eq!(uuids(random_selection(rows, &["played", "fresh"])), ["played", "fresh"]);
    }

    #[test]
    fn search_merge_preserves_group_order_and_first_duplicate() {
        let make = |uuid: &str, name: &str| json!({"stationuuid":uuid,"name":name,"url":"https://example.com"});
        let rows = merge_search(vec![
            vec![make("a", "name")],
            vec![make("b", "country"), make("a", "duplicate")],
            vec![make("c", "tag"), make("b", "duplicate")],
        ]);
        assert_eq!(rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["name", "country", "tag"]);
    }
    #[test]
    fn normalization_uses_original_url_only_for_empty_resolved() {
        let values = ["", "\r\n\t", "https://example.com/resolved\n", "file:///tmp/stream"];
        let rows = values.iter().enumerate().map(|(i, resolved)| json!({"stationuuid": i.to_string(), "url": "https://example.com/original", "url_resolved": resolved})).collect();
        let rows = normalize(rows);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].url, "https://example.com/original");
        assert_eq!(rows[1].url, "https://example.com/original");
        assert_eq!(rows[2].url, "https://example.com/resolved");
        assert_eq!(rows[0].name, "Unknown station");
    }
    #[test]
    fn normalization_filters_coordinates_and_deduplicates_in_order() {
        let rows = normalize(vec![
            json!({"stationuuid":"a", "url":"HTTP://x", "name":"A\n  B", "countrycode":"br", "geo_lat":"-90", "geo_long":180}),
            json!({"stationuuid":"a", "url":"https://x", "name":"duplicate"}),
            json!({"stationuuid":"b", "url":"https://x", "geo_lat":91}),
            json!({"stationuuid":"c", "url":"https://x", "geo_long":-181}),
        ]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "A B");
        assert_eq!(rows[0].country_code, "BR");
        assert_eq!(rows[0].latitude, Some(-90.0));
    }
    #[test]
    fn endpoints_and_mirrors() {
        assert_eq!(
            endpoint_world(),
            "/json/stations/search?has_geo_info=true&hidebroken=true&order=clickcount&reverse=true&limit=500"
        );
        assert_eq!(
            endpoint_country("BR"),
            "/json/stations/bycountrycodeexact/BR?hidebroken=true&order=clickcount&reverse=true&limit=25"
        );
        assert_eq!(
            endpoint_search("name", "são & jazz"),
            "/json/stations/search?name=s%C3%A3o%20%26%20jazz&hidebroken=true&order=clickcount&reverse=true&limit=80"
        );
        assert_eq!(endpoint_random(500), "/json/stations/search?hidebroken=true&order=random&limit=500");
        assert_eq!(endpoint_random(60), "/json/stations/search?hidebroken=true&order=random&limit=60");
        assert_eq!(endpoint_resolve("a,b"), "/json/stations/byuuid?uuids=a%2Cb");
        assert!(mirror_name("de1.api.radio-browser.info"));
        assert!(!mirror_name("api.radio-browser.info"));
        assert!(!mirror_name("bad_.api.radio-browser.info"));
        assert!(!mirror_name("a.api.radio-browser.info.evil"));
    }
    #[test]
    fn f7_endpoints_and_tag_counts() {
        assert_eq!(
            endpoint_top("votes", 50),
            "/json/stations/search?hidebroken=true&order=votes&reverse=true&limit=50"
        );
        assert_eq!(
            endpoint_search_limit("language", "português", 80),
            "/json/stations/search?language=portugu%C3%AAs&hidebroken=true&order=clickcount&reverse=true&limit=80"
        );
        let counts = parse_tag_counts(&[
            json!({"name": "jazz", "stationcount": 120}),
            json!({"name": "jazz", "stationcount": 999}),
            json!({"name": "", "stationcount": 3}),
            json!({"name": "rock", "stationcount": "45"}),
        ]);
        assert_eq!(
            counts,
            vec![TagCount { name: "jazz".into(), count: 120 }, TagCount { name: "rock".into(), count: 45 },]
        );
    }
    #[test]
    fn response_requires_one_bounded_array() {
        assert!(array(b"[]", 0).is_ok());
        assert!(array(b"[1,2]", 1).is_err());
        assert!(array(b"[] []", 3).is_err());
        assert!(array(b"{}", 3).is_err());
    }
    #[test]
    fn cache_validity_ttl_and_country_derivation() {
        let root = std::env::temp_dir().join(format!(
            "radio-api-test-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let path = root.join("world.json");
        let rows = vec![
            Station { uuid: "one".into(), country_code: "BR".into(), ..Default::default() },
            Station { uuid: "two".into(), country_code: "US".into(), ..Default::default() },
        ];
        write_cache(&path, &rows).unwrap();
        let (cached, stale) = read_cache(&path, None).unwrap();
        assert!(!stale);
        assert_eq!(country_from_world(cached, "BR")[0].uuid, "one");
        assert!(read_cache(&path, Some("BR")).is_none());
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - TTL - Duration::from_secs(1)).unwrap();
        assert!(read_cache(&path, None).unwrap().1);
        write_cache(&path, &[]).unwrap();
        assert!(read_cache(&path, None).is_none());
        assert!(read_cache(&path, Some("BR")).is_some());
        fs::remove_dir_all(root).unwrap();
    }
}
