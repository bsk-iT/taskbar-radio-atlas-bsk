//! Local music folder (F12): recursive scan into playable `file:` queue slots.
//! No tag reading — the file stem is the title and the parent folder is the artist line,
//! which matches how people actually organize a music folder.

use std::path::{Path, PathBuf};

use crate::model::Station;

const AUDIO_EXTS: [&str; 6] = ["mp3", "m4a", "ogg", "opus", "flac", "wav"];
const MAX_FILES: usize = 5_000;
const MAX_DEPTH: usize = 8;

/// Scan `root` recursively for audio files, sorted by path. Returns display stations whose
/// `url` is `file:<absolute-or-joined path>` — the player's local-file VOD slot.
pub fn scan_dir(root: &Path) -> Result<Vec<Station>, String> {
    if !root.is_dir() {
        return Err("pasta de música inválida".into());
    }
    let mut files = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if is_audio(&path) {
                files.push(path);
                if files.len() >= MAX_FILES {
                    break;
                }
            }
        }
        if files.len() >= MAX_FILES {
            break;
        }
    }
    files.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    Ok(files.iter().map(station_from_path).collect())
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|ext| AUDIO_EXTS.contains(&ext.as_str()))
}

fn station_from_path(path: &Path) -> Station {
    let title = path
        .file_stem()
        .map(|s| s.to_string_lossy().trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Sem título".into());
    let artist = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().trim().to_owned())
        .unwrap_or_default();
    let path_text = path.to_string_lossy().into_owned();
    Station {
        uuid: path_text.clone(),
        name: title,
        url: format!("file:{path_text}"),
        tags: artist,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_filters_sorts_and_tags() {
        let base = std::env::temp_dir().join(format!("radio-locals-test-{}", std::process::id()));
        let nested = base.join("Artist One");
        std::fs::create_dir_all(&nested).unwrap();
        for name in ["b song.mp3", "a song.flac", "notes.txt"] {
            std::fs::write(nested.join(name), b"x").unwrap();
        }
        std::fs::write(base.join("top.ogg"), b"x").unwrap();
        let stations = scan_dir(&base).unwrap();
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(stations.len(), 3);
        // Sorted by full path: "Artist One/a song" < "Artist One/b song" < "top"
        assert_eq!(stations[0].name, "a song");
        assert_eq!(stations[0].tags, "Artist One");
        assert!(stations[0].url.starts_with("file:"));
        assert!(stations[0].url.ends_with("a song.flac"));
        assert_eq!(stations[2].name, "top");
        assert!(scan_dir(Path::new("Z:/definitely/not/here")).is_err());
    }
}
