//! Persistent favorites, history and playback settings.
//!
//! Unlike `radio-state`, callers supply the selected station snapshot instead of looking it up
//! in runtime files. This also preserves the selected snapshot while a write waits for the lock.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Map, Value};

use crate::{model::Station, paths};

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

#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub favorites: Vec<Station>,
    pub recent: Vec<Station>,
    pub volume: u8,
    pub output: String,
    pub allow_fake_ip: bool,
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
        Ok(State {
            favorites: list("favorites", 500)?,
            recent: list("recent", 30)?,
            volume,
            output: output.to_owned(),
            allow_fake_ip,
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

// The original's sink-name charset plus braces: Windows endpoint IDs look like
// `{0.0.0.00000000}.{9f3b8e2a-...}`.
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
}
