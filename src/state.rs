//! Persistent favorites, history and playback settings.
//!
//! Unlike `radio-state`, callers supply the selected station snapshot instead of looking it up
//! in runtime files. This also preserves the selected snapshot while a write waits for the lock.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Map, Value};

use crate::{
    model::{self, Station},
    paths,
};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub enum StateError {
    MissingDataDirectory,
    InvalidState { path: PathBuf },
    InvalidInput(&'static str),
    Io { path: PathBuf, source: io::Error },
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingDataDirectory => write!(f, "LOCALAPPDATA is not set"),
            Self::InvalidState { path } => {
                write!(f, "saved state is invalid; refusing to overwrite {}", path.display())
            }
            Self::InvalidInput(message) => f.write_str(message),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for StateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// One configured lossless add-on service (F11): normalized HTTPS base URL + display name.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AddonEntry {
    pub url: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub favorites: Vec<Station>,
    pub recent: Vec<Station>,
    pub volume: u8,
    pub output: String,
    pub allow_fake_ip: bool,
    /// F7: retry a dropped stream with backoff instead of stopping (off = original behaviour).
    pub reconnect: bool,
    /// F7: record the playing stream to a file (see `record.rs` in the player).
    pub recording: bool,
    /// ListenBrainz user token; empty = scrobbling off. A credential, never logged.
    pub listenbrainz_token: String,
    /// Last day (`YYYY-MM-DD`) the update check ran; empty = never.
    pub update_checked: String,
    /// Lossless add-on services in lookup order (max 10).
    pub addons: Vec<AddonEntry>,
    /// Play history with timestamps for the local mixes (latest 1 000 plays).
    pub history: Vec<crate::model::PlayEntry>,
    /// EQ preset name ("flat" | "bass" | "vocal").
    pub eq_preset: String,
    /// Subscribed podcast feeds (max 50).
    pub podcasts: Vec<crate::podcasts::FeedSub>,
    /// Last played position per episode URL, for resume (max 100).
    pub podcast_progress: Vec<crate::podcasts::PodcastProgress>,
    /// Local music folder for the file scan (empty = unset).
    pub music_dir: String,
    /// Panel UI mode (0 radio, 1 music, 2 video, 3 podcasts); remembered between sessions.
    pub ui_mode: u8,
    /// Configured Subsonic server (base + user; the secret stays DPAPI-protected, never plain).
    pub subsonic: Option<crate::subsonic::Config>,
    pub subsonic_secret: String,
}

pub struct StateStore {
    path: PathBuf,
}

impl StateStore {
    pub fn new() -> Result<Self, StateError> {
        Ok(Self { path: paths::state_file().ok_or(StateError::MissingDataDirectory)? })
    }

    #[cfg(test)]
    fn with_path(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn load(&self) -> Result<State, StateError> {
        let _lock = self.lock()?;
        let data = self.read_or_create()?;
        self.decode(&data)
    }

    pub fn allow_fake_ip(&self) -> Result<bool, StateError> {
        Ok(self.load()?.allow_fake_ip)
    }

    pub fn toggle_favorite(&self, station: &Station) -> Result<State, StateError> {
        self.update(|data| {
            let favorites = data.get_mut("favorites").and_then(Value::as_array_mut).expect("validated favorites");
            let exists = favorites.iter().any(|item| item.get("uuid").and_then(Value::as_str) == Some(&station.uuid));
            favorites.retain(|item| item.get("uuid").and_then(Value::as_str) != Some(&station.uuid));
            if !exists {
                favorites
                    .insert(0, serde_json::to_value(station).map_err(|_| StateError::InvalidInput("invalid station"))?);
                favorites.truncate(500);
            }
            Ok(())
        })
    }

    /// Append one play to the timestamped history (consecutive replay within 60 s is one play).
    pub fn record_play(&self, station: &Station, at: u64) -> Result<State, StateError> {
        if station.uuid.is_empty() || at == 0 {
            return Err(StateError::InvalidInput("invalid play"));
        }
        self.update(|data| {
            let list = data.entry("history").or_insert_with(|| json!([]));
            let items = list.as_array_mut().ok_or(StateError::InvalidInput("invalid history"))?;
            let last_at = items
                .last()
                .and_then(|last| last.get("station").and_then(|s| s.get("uuid")).and_then(Value::as_str).map(|u| (u.to_owned(), last.get("at").and_then(Value::as_u64).unwrap_or(0))));
            if let Some((uuid, last_at)) = last_at {
                if uuid == station.uuid && at.saturating_sub(last_at) < 60 {
                    return Ok(());
                }
            }
            items.push(json!({ "station": serde_json::to_value(station).map_err(|_| StateError::InvalidInput("invalid station"))?, "at": at }));
            let excess = items.len().saturating_sub(1_000);
            if excess > 0 {
                items.drain(..excess);
            }
            Ok(())
        })
    }

    pub fn played(&self, station: &Station) -> Result<State, StateError> {
        self.update(|data| {
            let recent = data.get_mut("recent").and_then(Value::as_array_mut).expect("validated history");
            recent.retain(|item| item.get("uuid").and_then(Value::as_str) != Some(&station.uuid));
            recent.insert(0, serde_json::to_value(station).map_err(|_| StateError::InvalidInput("invalid station"))?);
            recent.truncate(30);
            Ok(())
        })
    }

    pub fn set_volume(&self, volume: u32) -> Result<State, StateError> {
        if volume > 100 {
            return Err(StateError::InvalidInput("volume must be between 0 and 100"));
        }
        self.update(|data| {
            data.insert("volume".into(), json!(volume));
            Ok(())
        })
    }

    /// Merge imported stations into favorites: existing entries win, new ones append in order.
    pub fn import_favorites(&self, stations: &[Station]) -> Result<State, StateError> {
        self.update(|data| {
            let favorites = data.get_mut("favorites").and_then(Value::as_array_mut).expect("validated favorites");
            for station in stations {
                if station.uuid.is_empty() || !model::is_http_url(&station.url) {
                    continue;
                }
                let exists = favorites.iter().any(|item| {
                    item.get("uuid").and_then(Value::as_str) == Some(station.uuid.as_str())
                        || item.get("url").and_then(Value::as_str) == Some(station.url.as_str())
                });
                if !exists && favorites.len() < 500 {
                    favorites
                        .push(serde_json::to_value(station).map_err(|_| StateError::InvalidInput("invalid station"))?);
                }
            }
            Ok(())
        })
    }

    pub fn set_reconnect(&self, on: bool) -> Result<State, StateError> {
        self.update(|data| {
            data.insert("reconnect".into(), json!(on));
            Ok(())
        })
    }

    pub fn set_recording(&self, on: bool) -> Result<State, StateError> {
        self.update(|data| {
            data.insert("recording".into(), json!(on));
            Ok(())
        })
    }

    pub fn set_listenbrainz_token(&self, token: &str) -> Result<State, StateError> {
        if !token.is_empty() && !valid_token(token) {
            return Err(StateError::InvalidInput("invalid ListenBrainz token"));
        }
        self.update(|data| {
            data.insert("listenbrainzToken".into(), json!(token));
            Ok(())
        })
    }

    pub fn set_update_checked(&self, day: &str) -> Result<State, StateError> {
        if !valid_day(day) {
            return Err(StateError::InvalidInput("invalid day"));
        }
        self.update(|data| {
            data.insert("updateChecked".into(), json!(day));
            Ok(())
        })
    }

    /// Register (or rename) an add-on service by its normalized base URL.
    pub fn add_addon(&self, url: &str, name: &str) -> Result<State, StateError> {
        let url = crate::addons::normalize_base(url).ok_or(StateError::InvalidInput("invalid addon url"))?;
        let name: String = name.trim().chars().take(120).collect();
        self.update(|data| {
            let list = data.entry("addons").or_insert_with(|| json!([]));
            let items = list.as_array_mut().ok_or(StateError::InvalidInput("invalid addons"))?;
            if let Some(existing) =
                items.iter_mut().find(|i| i.get("url").and_then(Value::as_str) == Some(url.as_str()))
            {
                if !name.is_empty() {
                    existing["name"] = json!(name);
                }
            } else {
                if items.len() >= 10 {
                    return Err(StateError::InvalidInput("addon limit reached"));
                }
                items.push(json!({ "url": url, "name": if name.is_empty() { "addon" } else { name.as_str() } }));
            }
            Ok(())
        })
    }

    pub fn remove_addon(&self, url: &str) -> Result<State, StateError> {
        let url = crate::addons::normalize_base(url).unwrap_or_else(|| url.trim().to_owned());
        self.update(|data| {
            if let Some(items) = data.get_mut("addons").and_then(Value::as_array_mut) {
                items.retain(|i| i.get("url").and_then(Value::as_str) != Some(url.as_str()));
            }
            Ok(())
        })
    }

    pub fn add_feed(&self, url: &str, title: &str) -> Result<State, StateError> {
        if !crate::podcasts::valid_feed_url(url) {
            return Err(StateError::InvalidInput("invalid feed url"));
        }
        let title: String = title.trim().chars().take(200).collect();
        self.update(|data| {
            let list = data.entry("podcasts").or_insert_with(|| json!([]));
            let items = list.as_array_mut().ok_or(StateError::InvalidInput("invalid podcasts"))?;
            if items.iter().any(|i| i.get("url").and_then(Value::as_str) == Some(url)) {
                return Ok(());
            }
            if items.len() >= 50 {
                return Err(StateError::InvalidInput("feed limit reached"));
            }
            items.push(json!({ "url": url, "title": if title.is_empty() { "Podcast" } else { title.as_str() } }));
            Ok(())
        })
    }

    pub fn remove_feed(&self, url: &str) -> Result<State, StateError> {
        self.update(|data| {
            if let Some(items) = data.get_mut("podcasts").and_then(Value::as_array_mut) {
                items.retain(|i| i.get("url").and_then(Value::as_str) != Some(url));
            }
            Ok(())
        })
    }

    /// Upsert one episode's resume position (most-recent 100 kept).
    pub fn save_podcast_progress(&self, url: &str, position_secs: u64, at: u64) -> Result<State, StateError> {
        if url.is_empty() || url.len() > 1_000 {
            return Err(StateError::InvalidInput("invalid episode url"));
        }
        self.update(|data| {
            let list = data.entry("podcastProgress").or_insert_with(|| json!([]));
            let items = list.as_array_mut().ok_or(StateError::InvalidInput("invalid progress"))?;
            items.retain(|i| i.get("url").and_then(Value::as_str) != Some(url));
            items.push(json!({ "url": url, "position_secs": position_secs, "updated_at": at }));
            let excess = items.len().saturating_sub(100);
            if excess > 0 {
                items.drain(..excess);
            }
            Ok(())
        })
    }

    pub fn set_subsonic(&self, config: &crate::subsonic::Config, secret_b64: &str) -> Result<State, StateError> {
        if crate::subsonic::valid_base(&config.base).is_none()
            || config.username.is_empty()
            || config.username.len() > 200
            || secret_b64.len() > 8_192
            || crate::subsonic::b64_decode(secret_b64).is_none()
        {
            return Err(StateError::InvalidInput("invalid subsonic config"));
        }
        self.update(|data| {
            data.insert("subsonic".into(), json!({ "base": config.base, "username": config.username }));
            data.insert("subsonicSecret".into(), json!(secret_b64));
            Ok(())
        })
    }

    pub fn clear_subsonic(&self) -> Result<State, StateError> {
        self.update(|data| {
            data.remove("subsonic");
            data.remove("subsonicSecret");
            Ok(())
        })
    }

    pub fn set_music_dir(&self, dir: &str) -> Result<State, StateError> {
        let dir = dir.trim();
        if dir.len() > 1_000 || dir.bytes().any(|b| b < b' ' || b == 0x7f) {
            return Err(StateError::InvalidInput("invalid music dir"));
        }
        self.update(|data| {
            data.insert("musicDir".into(), json!(dir));
            Ok(())
        })
    }

    pub fn set_eq(&self, preset: &str) -> Result<State, StateError> {
        if crate::player::eq::EqPreset::from_name(preset).is_none() {
            return Err(StateError::InvalidInput("invalid EQ preset"));
        }
        self.update(|data| {
            data.insert("eq".into(), json!(preset));
            Ok(())
        })
    }

    pub fn set_ui_mode(&self, mode: u8) -> Result<State, StateError> {
        if mode > 3 {
            return Err(StateError::InvalidInput("invalid ui mode"));
        }
        self.update(|data| {
            data.insert("uiMode".into(), json!(mode));
            Ok(())
        })
    }

    pub fn set_output(&self, output: &str) -> Result<State, StateError> {
        if !valid_output(output) {
            return Err(StateError::InvalidInput("invalid audio output"));
        }
        self.update(|data| {
            data.insert("output".into(), json!(output));
            Ok(())
        })
    }

    fn lock(&self) -> Result<File, StateError> {
        let dir = self.path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::create_dir_all(dir).map_err(|source| self.io_error(source))?;
        let lock_path = dir.join("state.lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|source| StateError::Io { path: lock_path, source })?;
        lock.lock().map_err(|source| self.io_error(source))?;
        Ok(lock)
    }

    fn io_error(&self, source: io::Error) -> StateError {
        StateError::Io { path: self.path.clone(), source }
    }
    fn invalid(&self) -> StateError {
        StateError::InvalidState { path: self.path.clone() }
    }

    fn read_or_create(&self) -> Result<Map<String, Value>, StateError> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let data = json!({"favorites": [], "recent": [], "volume": 70}).as_object().expect("object").clone();
                self.write(&data)?;
                return Ok(data);
            }
            Err(source) => return Err(self.io_error(source)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|source| self.io_error(source))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(self.invalid());
        }
        let data: Map<String, Value> = serde_json::from_slice(&bytes).map_err(|_| self.invalid())?;
        self.decode(&data)?;
        Ok(data)
    }

    fn decode(&self, data: &Map<String, Value>) -> Result<State, StateError> {
        let list = |key: &str, limit| -> Result<Vec<Station>, StateError> {
            let rows = data.get(key).and_then(Value::as_array).ok_or_else(|| self.invalid())?;
            if rows.len() > limit {
                return Err(self.invalid());
            }
            rows.iter()
                .map(|row| {
                    if !row.is_object() {
                        return Err(self.invalid());
                    }
                    serde_json::from_value(row.clone()).map_err(|_| self.invalid())
                })
                .collect()
        };
        // radio-state validates `(.volume // 70)` and `(.output // "")`: null takes the default and
        // any number in range is accepted; the panel rounds it (RadioAtlas.qml:675).
        let volume = match data.get("volume") {
            None | Some(Value::Null) => 70,
            Some(value) => {
                value.as_f64().filter(|value| (0.0..=100.0).contains(value)).ok_or_else(|| self.invalid())?.round()
                    as u8
            }
        };
        let output = match data.get("output") {
            None | Some(Value::Null) => "",
            Some(value) => value.as_str().filter(|value| valid_output(value)).ok_or_else(|| self.invalid())?,
        };
        let allow_fake_ip = match data.get("allowFakeIp") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| self.invalid())?,
        };
        let flag = |key: &str| -> Result<bool, StateError> {
            match data.get(key) {
                None | Some(Value::Null) => Ok(false),
                Some(value) => value.as_bool().ok_or_else(|| self.invalid()),
            }
        };
        let text = |key: &str| -> Result<String, StateError> {
            match data.get(key) {
                None | Some(Value::Null) => Ok(String::new()),
                Some(value) => Ok(value.as_str().ok_or_else(|| self.invalid())?.to_owned()),
            }
        };
        let listenbrainz_token = text("listenbrainzToken")?;
        if !listenbrainz_token.is_empty() && !valid_token(&listenbrainz_token) {
            return Err(self.invalid());
        }
        let update_checked = text("updateChecked")?;
        if !update_checked.is_empty() && !valid_day(&update_checked) {
            return Err(self.invalid());
        }
        let addons = match data.get("addons") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(rows)) => {
                let mut entries: Vec<AddonEntry> = Vec::new();
                for row in rows.iter().take(10) {
                    let obj = row.as_object().ok_or_else(|| self.invalid())?;
                    let raw_url = obj.get("url").and_then(Value::as_str).ok_or_else(|| self.invalid())?;
                    let url = crate::addons::normalize_base(raw_url).ok_or_else(|| self.invalid())?;
                    let name: String =
                        obj.get("name").and_then(Value::as_str).unwrap_or("").chars().take(120).collect();
                    let entry =
                        AddonEntry { url: url.clone(), name: if name.is_empty() { "addon".into() } else { name } };
                    if !entries.iter().any(|e| e.url == url) {
                        entries.push(entry);
                    }
                }
                entries
            }
            Some(_) => return Err(self.invalid()),
        };
        let podcasts = decode_feeds(&self.path, data.get("podcasts"))?;
        let podcast_progress = decode_progress(&self.path, data.get("podcastProgress"))?;
        Ok(State {
            favorites: list("favorites", 500)?,
            recent: list("recent", 30)?,
            volume,
            output: output.to_owned(),
            allow_fake_ip,
            reconnect: flag("reconnect")?,
            recording: flag("recording")?,
            listenbrainz_token,
            update_checked,
            addons,
            history: decode_history(&self.path, data.get("history"))?,
            podcasts,
            podcast_progress,
            subsonic: match data.get("subsonic") {
                None | Some(Value::Null) => None,
                Some(obj) => {
                    let base = obj.get("base").and_then(Value::as_str).unwrap_or("");
                    let username = obj.get("username").and_then(Value::as_str).unwrap_or("");
                    match crate::subsonic::valid_base(base) {
                        Some(base) if !username.is_empty() && username.len() <= 200 => {
                            Some(crate::subsonic::Config { base, username: username.to_owned() })
                        }
                        _ => return Err(self.invalid()),
                    }
                }
            },
            subsonic_secret: text("subsonicSecret")?,
            music_dir: {
                let dir = text("musicDir")?;
                if dir.len() > 1_000 || dir.bytes().any(|b| b < b' ' || b == 0x7f) {
                    return Err(self.invalid());
                }
                dir
            },
            eq_preset: {
                let name = text("eq")?;
                if name.is_empty() {
                    "flat".to_owned()
                } else if crate::player::eq::EqPreset::from_name(&name).is_some() {
                    name
                } else {
                    return Err(self.invalid());
                }
            },
            ui_mode: match data.get("uiMode") {
                None | Some(Value::Null) => 0,
                Some(value) => {
                    let mode = value.as_u64().filter(|n| *n < 4).ok_or_else(|| self.invalid())?;
                    mode as u8
                }
            },
        })
    }

    fn update(
        &self,
        change: impl FnOnce(&mut Map<String, Value>) -> Result<(), StateError>,
    ) -> Result<State, StateError> {
        let _lock = self.lock()?;
        let mut data = self.read_or_create()?;
        change(&mut data)?;
        let state = self.decode(&data)?;
        self.write(&data)?;
        Ok(state)
    }

    fn write(&self, data: &Map<String, Value>) -> Result<(), StateError> {
        let bytes = serde_json::to_vec(data).map_err(|_| self.invalid())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(self.invalid());
        }
        self.decode(data)?;
        let dir = self.path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let (temp_path, mut file) = loop {
            let name = format!(".state-{}-{}.tmp", std::process::id(), TEMP_COUNTER.fetch_add(1, Ordering::Relaxed));
            let path = dir.join(name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => break (path, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(source) => return Err(self.io_error(source)),
            }
        };
        let result = (|| {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp_path, &self.path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result.map_err(|source| self.io_error(source))
    }
}

/// ListenBrainz tokens are opaque; accept printable non-space ASCII up to a generous bound.
fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 256 && token.bytes().all(|b| (33..=126).contains(&b))
}

/// `YYYY-MM-DD` shape check (no calendar validation; it is only a throttle stamp).
fn valid_day(day: &str) -> bool {
    let b = day.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn decode_feeds(path: &std::path::Path, value: Option<&Value>) -> Result<Vec<crate::podcasts::FeedSub>, StateError> {
    let Some(Value::Array(rows)) = value else {
        return match value {
            None | Some(Value::Null) => Ok(Vec::new()),
            _ => Err(StateError::InvalidState { path: path.to_path_buf() }),
        };
    };
    let mut feeds = Vec::new();
    for row in rows.iter().take(50) {
        let obj = row.as_object().ok_or_else(|| StateError::InvalidState { path: path.to_path_buf() })?;
        let url = obj
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| StateError::InvalidState { path: path.to_path_buf() })?;
        if !crate::podcasts::valid_feed_url(url) {
            return Err(StateError::InvalidState { path: path.to_path_buf() });
        }
        let title: String = obj.get("title").and_then(Value::as_str).unwrap_or("").chars().take(200).collect();
        let feed = crate::podcasts::FeedSub {
            url: url.to_owned(),
            title: if title.is_empty() { "Podcast".into() } else { title },
        };
        if !feeds.iter().any(|f: &crate::podcasts::FeedSub| f.url == feed.url) {
            feeds.push(feed);
        }
    }
    Ok(feeds)
}

fn decode_progress(
    path: &std::path::Path,
    value: Option<&Value>,
) -> Result<Vec<crate::podcasts::PodcastProgress>, StateError> {
    let Some(Value::Array(rows)) = value else {
        return match value {
            None | Some(Value::Null) => Ok(Vec::new()),
            _ => Err(StateError::InvalidState { path: path.to_path_buf() }),
        };
    };
    let mut entries = Vec::new();
    for row in rows.iter().take(100) {
        let url = row.get("url").and_then(Value::as_str).unwrap_or("");
        let position_secs = row.get("position_secs").and_then(Value::as_u64).unwrap_or(0);
        let updated_at = row.get("updated_at").and_then(Value::as_u64).unwrap_or(0);
        if url.is_empty() || url.len() > 1_000 {
            return Err(StateError::InvalidState { path: path.to_path_buf() });
        }
        entries.push(crate::podcasts::PodcastProgress { url: url.to_owned(), position_secs, updated_at });
    }
    Ok(entries)
}

/// History entries are validated strictly (a malformed entry invalidates the file, like favorites).
fn decode_history(path: &std::path::Path, value: Option<&Value>) -> Result<Vec<crate::model::PlayEntry>, StateError> {
    let Some(Value::Array(rows)) = value else {
        return match value {
            None | Some(Value::Null) => Ok(Vec::new()),
            _ => Err(StateError::InvalidState { path: path.to_path_buf() }),
        };
    };
    let mut entries = Vec::new();
    for row in rows.iter().take(1_000) {
        let station: Station = serde_json::from_value(row.get("station").cloned().unwrap_or(Value::Null))
            .map_err(|_| StateError::InvalidState { path: path.to_path_buf() })?;
        let at = row
            .get("at")
            .and_then(Value::as_u64)
            .filter(|at| *at > 0)
            .ok_or(StateError::InvalidState { path: path.to_path_buf() })?;
        if !station.uuid.is_empty() {
            entries.push(crate::model::PlayEntry { station, at });
        }
    }
    Ok(entries)
}

// Windows endpoint IDs look like `{0.0.0.00000000}.{9f3b8e2a-...}`; the braces and separators are the original's sink-name charset.
fn valid_output(output: &str) -> bool {
    output.len() <= 160 && output.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:+-{}".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    struct Fixture {
        dir: PathBuf,
        store: StateStore,
    }
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "radio-state-test-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let store = StateStore::with_path(dir.join("state.json"));
            Self { dir, store }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
    fn station(id: usize) -> Station {
        Station {
            uuid: format!("{id:08x}-1234-1234-1234-123456789abc"),
            name: format!("Station {id}"),
            ..Station::default()
        }
    }

    #[test]
    fn defaults_and_first_run_file() {
        let f = Fixture::new();
        let state = f.store.load().unwrap();
        assert!(state.favorites.is_empty() && state.recent.is_empty());
        assert_eq!((state.volume, state.output.as_str(), state.allow_fake_ip), (70, "", false));
        let saved: Value = serde_json::from_slice(&fs::read(&f.store.path).unwrap()).unwrap();
        assert_eq!(saved, json!({"favorites": [], "recent": [], "volume": 70}));
    }

    #[test]
    fn favorite_toggle_caps_and_history_dedupes() {
        let f = Fixture::new();
        let rows: Vec<_> = (0..500).map(station).collect();
        fs::create_dir_all(&f.dir).unwrap();
        fs::write(&f.store.path, serde_json::to_vec(&json!({"favorites": rows, "recent": []})).unwrap()).unwrap();
        let state = f.store.toggle_favorite(&station(500)).unwrap();
        assert_eq!(state.favorites.len(), 500);
        assert_eq!(state.favorites[0], station(500));
        assert!(!state.favorites.contains(&station(499)));
        assert_eq!(f.store.toggle_favorite(&station(500)).unwrap().favorites.len(), 499);
        for id in 0..31 {
            f.store.played(&station(id)).unwrap();
        }
        let mut snapshot = station(10);
        snapshot.name = "Updated snapshot".into();
        let state = f.store.played(&snapshot).unwrap();
        assert_eq!(state.recent.len(), 30);
        assert_eq!(state.recent[0], snapshot);
        assert_eq!(state.recent.iter().filter(|s| s.uuid == snapshot.uuid).count(), 1);
    }

    #[test]
    fn scalar_validation_and_unknown_fields() {
        let f = Fixture::new();
        fs::create_dir_all(&f.dir).unwrap();
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"allowFakeIp":true,"extra":{"keep":1}}"#).unwrap();
        assert!(f.store.allow_fake_ip().unwrap());
        assert!(f.store.set_volume(101).is_err());
        for invalid in ["café", "bad space", &"x".repeat(161)] {
            assert!(f.store.set_output(invalid).is_err());
        }
        assert_eq!(f.store.set_volume(42).unwrap().volume, 42);
        assert_eq!(f.store.set_output("sink._:+-9").unwrap().output, "sink._:+-9");
        let endpoint = "{0.0.0.00000000}.{9f3b8e2a-1c4d-4e5f-8a6b-7c8d9e0f1a2b}";
        assert_eq!(f.store.set_output(endpoint).unwrap().output, endpoint);
        let saved: Value = serde_json::from_slice(&fs::read(&f.store.path).unwrap()).unwrap();
        assert_eq!(saved["extra"], json!({"keep": 1}));
        assert_eq!(saved["allowFakeIp"], true);
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"allowFakeIp":false}"#).unwrap();
        assert!(!f.store.allow_fake_ip().unwrap());
        assert!(!f.store.set_output("").unwrap().allow_fake_ip);
    }

    #[test]
    fn null_and_fractional_scalars_follow_the_original() {
        let f = Fixture::new();
        fs::create_dir_all(&f.dir).unwrap();
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"volume":null,"output":null}"#).unwrap();
        let state = f.store.load().unwrap();
        assert_eq!((state.volume, state.output.as_str()), (70, ""));
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"volume":70.5}"#).unwrap();
        assert_eq!(f.store.load().unwrap().volume, 71);
    }

    #[test]
    fn invalid_input_never_overwrites_state() {
        let f = Fixture::new();
        fs::create_dir_all(&f.dir).unwrap();
        let mut invalid = vec![b"{".to_vec(), vec![b' '; MAX_BYTES as usize + 1]];
        for value in [json!("true"), json!(1), Value::Null, json!([]), json!({})] {
            invalid.push(serde_json::to_vec(&json!({"favorites":[], "recent":[], "allowFakeIp":value})).unwrap());
        }
        invalid.push(serde_json::to_vec(&json!({"favorites":vec![json!({}); 501], "recent":[]})).unwrap());
        invalid.push(serde_json::to_vec(&json!({"favorites":[], "recent":[], "volume":100.5})).unwrap());
        invalid.push(serde_json::to_vec(&json!({"favorites":[], "recent":[], "volume":"70"})).unwrap());
        invalid.push(serde_json::to_vec(&json!({"favorites":[], "recent":vec![json!({}); 31]})).unwrap());
        invalid.push(serde_json::to_vec(&json!({"favorites":[], "recent":[], "output":"café"})).unwrap());
        invalid.push(serde_json::to_vec(&json!({"favorites":[{"uuid":42}], "recent":[]})).unwrap());
        for bytes in invalid {
            fs::write(&f.store.path, &bytes).unwrap();
            assert!(matches!(f.store.set_volume(42), Err(StateError::InvalidState { path }) if path == f.store.path));
            assert_eq!(fs::read(&f.store.path).unwrap(), bytes);
        }
    }

    #[test]
    fn concurrent_updates_do_not_lose_stations() {
        let f = Fixture::new();
        std::thread::scope(|scope| {
            for id in 0..20 {
                let store = &f.store;
                scope.spawn(move || {
                    store.toggle_favorite(&station(id)).unwrap();
                });
            }
        });
        assert_eq!(f.store.load().unwrap().favorites.len(), 20);
    }

    #[test]
    fn growth_past_limit_does_not_replace_file() {
        let f = Fixture::new();
        fs::create_dir_all(&f.dir).unwrap();
        let mut data = json!({"favorites": [], "recent": [], "volume": 0, "padding": ""});
        let size = serde_json::to_vec(&data).unwrap().len();
        data["padding"] = json!("x".repeat(MAX_BYTES as usize - size));
        let bytes = serde_json::to_vec(&data).unwrap();
        fs::write(&f.store.path, &bytes).unwrap();
        assert!(matches!(f.store.set_volume(100), Err(StateError::InvalidState { .. })));
        assert_eq!(fs::read(&f.store.path).unwrap(), bytes);
    }

    #[test]
    fn f7_fields_defaults_roundtrip_and_import() {
        let f = Fixture::new();
        let state = f.store.load().unwrap();
        assert!(!state.reconnect && !state.recording);
        assert!(state.listenbrainz_token.is_empty() && state.update_checked.is_empty());
        assert!(f.store.set_reconnect(true).unwrap().reconnect);
        assert!(f.store.set_recording(true).unwrap().recording);
        assert_eq!(f.store.set_listenbrainz_token("tok-123_ABC").unwrap().listenbrainz_token, "tok-123_ABC");
        assert!(matches!(f.store.set_listenbrainz_token("tem espaço"), Err(StateError::InvalidInput(_))));
        assert_eq!(f.store.set_update_checked("2026-12-16").unwrap().update_checked, "2026-12-16");
        assert!(matches!(f.store.set_update_checked("16/12/2026"), Err(StateError::InvalidInput(_))));
        // Import: existing wins on uuid OR url, new appends, non-http is dropped.
        let mut one = station(1);
        one.url = "https://one.example/s".into();
        f.store.toggle_favorite(&one).unwrap();
        let mut dup_url = station(2);
        dup_url.url = one.url.clone();
        let mut fresh = station(3);
        fresh.url = "https://example.com/s".into();
        let mut bad = station(4);
        bad.url = "file:///x.mp3".into();
        let state = f.store.import_favorites(&[dup_url, fresh, bad]).unwrap();
        assert_eq!(state.favorites.len(), 2);
        assert_eq!(state.favorites[1].uuid, station(3).uuid);
        // Invalid persisted F7 fields are refused like the rest of the schema.
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"reconnect":"yes"}"#).unwrap();
        assert!(matches!(f.store.load(), Err(StateError::InvalidState { .. })));
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"updateChecked":"ontem"}"#).unwrap();
        assert!(matches!(f.store.load(), Err(StateError::InvalidState { .. })));
    }

    #[test]
    fn eq_preset_roundtrip_and_validation() {
        let f = Fixture::new();
        assert_eq!(f.store.load().unwrap().eq_preset, "flat");
        assert_eq!(f.store.set_eq("bass").unwrap().eq_preset, "bass");
        assert!(matches!(f.store.set_eq("loud"), Err(StateError::InvalidInput(_))));
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"eq":"loud"}"#).unwrap();
        assert!(matches!(f.store.load(), Err(StateError::InvalidState { .. })));
    }

    #[test]
    fn addons_roundtrip_dedupe_and_validation() {
        let f = Fixture::new();
        assert!(f.store.load().unwrap().addons.is_empty());
        let state = f.store.add_addon("https://addon.example/manifest.json", "Demo").unwrap();
        assert_eq!(state.addons.len(), 1);
        assert_eq!(state.addons[0].url, "https://addon.example/");
        assert_eq!(state.addons[0].name, "Demo");
        // Same service again renames instead of duplicating.
        let state = f.store.add_addon("https://addon.example/", "Demo 2").unwrap();
        assert_eq!(state.addons.len(), 1);
        assert_eq!(state.addons[0].name, "Demo 2");
        assert!(matches!(f.store.add_addon("http://addon.example", "x"), Err(StateError::InvalidInput(_))));
        let state = f.store.remove_addon("https://addon.example/manifest.json").unwrap();
        assert!(state.addons.is_empty());
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"addons":[{"url":"http://x.example","name":"bad"}]}"#)
            .unwrap();
        assert!(matches!(f.store.load(), Err(StateError::InvalidState { .. })));
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"addons":"nope"}"#).unwrap();
        assert!(matches!(f.store.load(), Err(StateError::InvalidState { .. })));
    }

    #[test]
    fn history_records_dedupes_and_caps() {
        let f = Fixture::new();
        f.store.record_play(&station(1), 1_000).unwrap();
        // Same station inside 60 s is the same play.
        let state = f.store.record_play(&station(1), 1_030).unwrap();
        assert_eq!(state.history.len(), 1);
        let state = f.store.record_play(&station(1), 2_000).unwrap();
        assert_eq!(state.history.len(), 2);
        assert_eq!(state.history[1].at, 2_000);
        assert!(matches!(f.store.record_play(&station(2), 0), Err(StateError::InvalidInput(_))));
        // Cap: a 1 000-entry file + one new play stays at 1 000, oldest dropped.
        let rows: Vec<String> = (0..1_000)
            .map(|i| {
                format!(
                    r#"{{"station":{{"uuid":"u{i}","name":"S{i}","url":"https://x.example/s"}},"at":{}}}"#,
                    10_000 + i
                )
            })
            .collect();
        fs::write(&f.store.path, format!(r#"{{"favorites":[],"recent":[],"history":[{}]}}"#, rows.join(","))).unwrap();
        let state = f.store.record_play(&station(9), 99_999).unwrap();
        assert_eq!(state.history.len(), 1_000);
        assert_eq!(state.history[0].station.uuid, "u1");
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"history":[{"station":{"uuid":""},"at":1}]}"#)
            .unwrap();
        assert!(f.store.load().unwrap().history.is_empty());
        fs::write(&f.store.path, br#"{"favorites":[],"recent":[],"history":[{"station":{"uuid":"u"},"at":0}]}"#)
            .unwrap();
        assert!(matches!(f.store.load(), Err(StateError::InvalidState { .. })));
    }
}
