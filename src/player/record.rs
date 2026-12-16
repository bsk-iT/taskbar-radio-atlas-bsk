//! Stream recorder: tees the post-ICY audio bytes (what the network thread reads) to a file.
//! The demuxer announces the codec after the first bytes, so the file starts as `.audio` and is
//! renamed to the codec extension when closed.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Recorder {
    dir: PathBuf,
    file: Option<File>,
    path: Option<PathBuf>,
    codec_ext: Option<String>,
}

impl Recorder {
    pub fn new() -> Option<Self> {
        crate::paths::data_dir().map(|dir| Self {
            dir: dir.join("recordings"),
            file: None,
            path: None,
            codec_ext: None,
        })
    }

    /// Append one network chunk; opens the file lazily on the first chunk of a play.
    pub fn offer(&mut self, station: &str, bytes: &[u8]) -> io::Result<()> {
        if self.file.is_none() {
            fs::create_dir_all(&self.dir)?;
            let path = self.dir.join(format!("{} {}.audio", stamp_now(), sanitize(station)));
            self.file = Some(File::create(&path)?);
            self.path = Some(path);
        }
        self.file.as_mut().expect("opened above").write_all(bytes)
    }

    /// The demuxer config: remember the extension for the rename on close.
    pub fn set_codec(&mut self, ext: &str) {
        self.codec_ext = Some(ext.to_owned());
    }

    /// Flush and rename `.audio` to the codec extension when known. Safe to call twice.
    pub fn close(&mut self) {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
        if let (Some(path), Some(ext)) = (&self.path, &self.codec_ext) {
            if path.extension().is_none_or(|e| e != ext.as_str()) {
                let renamed = path.with_extension(ext);
                let _ = fs::rename(path, renamed);
            }
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.close();
    }
}

/// Windows-forbidden filename chars (and controls) become `_`; result is bounded and trimmed.
pub fn sanitize(name: &str) -> String {
    let cleaned: String =
        name.chars()
            .map(|c| {
                if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                    '_'
                } else {
                    c
                }
            })
            .take(60)
            .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "estacao".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// Today in UTC as `YYYY-MM-DD` (also the update-check throttle stamp).
pub(crate) fn today_utc() -> String {
    stamp_now()[..10].to_owned()
}

fn stamp_now() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format_stamp(secs)
}

/// `YYYY-MM-DD HHmmss` in UTC from epoch seconds (Howard Hinnant's civil-from-days).
fn format_stamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02} {:02}{:02}{:02}", tod / 3600, (tod / 60) % 60, tod % 60)
}

fn civil_from_days(z_in: i64) -> (i64, u32, u32) {
    let z = z_in + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_rules() {
        assert_eq!(sanitize("Rádio  FM"), "Rádio  FM");
        assert_eq!(sanitize("a/b:c*d"), "a_b_c_d");
        assert_eq!(sanitize("  ..  "), "estacao");
        assert_eq!(sanitize(""), "estacao");
        assert_eq!(sanitize(&"x".repeat(80)).chars().count(), 60);
    }

    #[test]
    fn stamp_known_dates() {
        assert_eq!(format_stamp(0), "1970-01-01 000000");
        // 2026-12-16T17:50:06Z
        assert_eq!(format_stamp(1_797_443_406), "2026-12-16 175006");
    }

    #[test]
    fn recorder_writes_and_renames() {
        let dir = std::env::temp_dir().join(format!("radio-record-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut rec = Recorder { dir: dir.clone(), file: None, path: None, codec_ext: None };
        rec.offer("Minha Rádio", b"abc").unwrap();
        rec.offer("Minha Rádio", b"def").unwrap();
        rec.set_codec("mp3");
        rec.close();
        let names: Vec<String> =
            fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 1);
        assert!(names[0].ends_with(".mp3"), "{names:?}");
        assert!(names[0].contains("Minha Rádio"), "{names:?}");
        assert_eq!(fs::read(dir.join(&names[0])).unwrap(), b"abcdef");
        let _ = fs::remove_dir_all(&dir);
    }
}
