//! ListenBrainz scrobbling (opt-in, user token). Behaviour follows NepTune's ListenBrainz client:
//! `playing_now` is fire-and-forget; real listens queue on disk (bounded) and flush in batches.
//! The token is a credential: it lives in `state.json` and is never logged.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::net;

const API: &str = "https://api.listenbrainz.org";
const MAX_QUEUED: usize = 500;
const BATCH: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listen {
    pub artist: String,
    pub track: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    pub listened_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

fn options(token: &str) -> net::Options {
    net::Options {
        connect_timeout: Duration::from_secs(4),
        timeout: Duration::from_secs(12),
        max_body: 65_536,
        https_only: true,
        headers: vec![
            ("Authorization".to_owned(), format!("Token {token}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ],
        ..Default::default()
    }
}

/// Check a token with ListenBrainz; returns the user name it belongs to.
pub fn validate_token(token: &str) -> Result<String, String> {
    let token = token.trim();
    if token.is_empty() {
        return Err("Token vazio".into());
    }
    let response = net::get(&format!("{API}/1/validate-token"), &options(token)).map_err(|e| e.to_string())?;
    if response.status != 200 {
        return Err(format!("ListenBrainz respondeu HTTP {}", response.status));
    }
    let body: Value = serde_json::from_slice(&response.body).map_err(|e| e.to_string())?;
    if body.get("valid").and_then(Value::as_bool) != Some(true) {
        return Err("Token inválido".into());
    }
    body.get("user_name")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "ListenBrainz não identificou o usuário".into())
}

fn submit(token: &str, listen_type: &str, listens: &[Listen]) -> Result<(), String> {
    let body = serde_json::to_vec(&payload(listen_type, listens)).map_err(|e| e.to_string())?;
    let response = net::post(&format!("{API}/1/submit-listens"), &options(token), &body).map_err(|e| e.to_string())?;
    if (200..300).contains(&response.status) {
        Ok(())
    } else {
        Err(format!("HTTP {}", response.status))
    }
}

/// The submit-listens body: `listened_at` only for real listens, never for `playing_now`.
fn payload(listen_type: &str, listens: &[Listen]) -> Value {
    let items: Vec<Value> = listens
        .iter()
        .map(|listen| {
            let mut metadata = json!({
                "artist_name": listen.artist,
                "track_name": listen.track,
                "media_player": "taskbar-radio-atlas-bsk",
            });
            if let Some(album) = &listen.album {
                metadata["release_name"] = json!(album);
            }
            let info = &mut metadata["additional_info"];
            info["submission_client"] = json!("taskbar-radio-atlas-bsk");
            info["submission_client_version"] = json!(env!("CARGO_PKG_VERSION"));
            if let Some(duration) = listen.duration_ms {
                info["duration_ms"] = json!(duration);
            }
            if listen_type == "playing_now" {
                json!({ "track_metadata": metadata })
            } else {
                json!({ "listened_at": listen.listened_at, "track_metadata": metadata })
            }
        })
        .collect();
    json!({ "listen_type": listen_type, "payload": items })
}

fn queue_path() -> Option<PathBuf> {
    crate::paths::data_dir().map(|dir| dir.join("listenbrainz_queue.json"))
}

fn load_queue() -> Vec<Listen> {
    let Some(path) = queue_path() else { return Vec::new() };
    let Ok(bytes) = fs::read(&path) else { return Vec::new() };
    serde_json::from_slice::<Vec<Listen>>(&bytes)
        .map_or_else(|_| Vec::new(), |rows| rows.into_iter().take(MAX_QUEUED).collect())
}

fn save_queue(queue: &[Listen]) {
    let Some(path) = queue_path() else { return };
    let Some(dir) = path.parent() else { return };
    let _ = fs::create_dir_all(dir);
    let Ok(bytes) = serde_json::to_vec(queue) else { return };
    let tmp = dir.join("listenbrainz_queue.json.tmp");
    let write = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()
    })();
    if write.is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

fn push_capped(mut queue: Vec<Listen>, listen: Listen) -> Vec<Listen> {
    queue.push(listen);
    if queue.len() > MAX_QUEUED {
        queue.drain(..queue.len() - MAX_QUEUED);
    }
    queue
}

/// "Playing now" on the profile; nothing is queued if it fails.
pub fn playing_now(token: &str, artist: &str, track: &str, album: Option<&str>) {
    if token.is_empty() || artist.is_empty() || track.is_empty() {
        return;
    }
    let listen = Listen {
        artist: artist.to_owned(),
        track: track.to_owned(),
        album: album.map(str::to_owned),
        listened_at: 0,
        duration_ms: None,
    };
    let token = token.to_owned();
    std::thread::spawn(move || {
        let _ = submit(&token, "playing_now", &[listen]);
    });
}

/// Record a finished listen, then flush everything waiting in batches.
pub fn listened(token: &str, listen: Listen) {
    if token.is_empty() || listen.artist.is_empty() || listen.track.is_empty() {
        return;
    }
    save_queue(&push_capped(load_queue(), listen));
    flush(token.to_owned());
}

fn flush(token: String) {
    std::thread::spawn(move || loop {
        let queue = load_queue();
        if queue.is_empty() {
            return;
        }
        let batch: Vec<Listen> = queue.iter().take(BATCH).cloned().collect();
        let listen_type = if batch.len() == 1 { "single" } else { "import" };
        if submit(&token, listen_type, &batch).is_err() {
            return; // kept for the next listen
        }
        save_queue(&queue.iter().skip(batch.len()).cloned().collect::<Vec<_>>());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listen() -> Listen {
        Listen {
            artist: "Artista".into(),
            track: "Faixa".into(),
            album: Some("Álbum".into()),
            listened_at: 1_700_000_000,
            duration_ms: Some(200_000),
        }
    }

    #[test]
    fn payload_shapes() {
        let now = payload("playing_now", &[listen()]);
        assert_eq!(now["listen_type"], "playing_now");
        assert!(now["payload"][0].get("listened_at").is_none());
        assert_eq!(now["payload"][0]["track_metadata"]["release_name"], "Álbum");
        assert_eq!(now["payload"][0]["track_metadata"]["additional_info"]["duration_ms"], 200_000);
        let done = payload("single", &[listen()]);
        assert_eq!(done["payload"][0]["listened_at"], 1_700_000_000);
    }

    #[test]
    fn queue_caps_at_max() {
        let mut queue = Vec::new();
        for i in 0..(MAX_QUEUED + 10) {
            queue = push_capped(queue, Listen { listened_at: i as u64, ..listen() });
        }
        assert_eq!(queue.len(), MAX_QUEUED);
        assert_eq!(queue[0].listened_at, 10);
    }
}
