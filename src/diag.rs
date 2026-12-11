//! Support diagnostics: a small log of what went wrong (taskbar widget fallback, playback and
//! catalog failures), so users can attach it to a bug report. Written to
//! %LOCALAPPDATA%\taskbar-radio-atlas-bsk\diagnostics.log and copied from the taskbar menu.
//!
//! Privacy: error messages and the app and Windows versions. Never user names, IP addresses,
//! station URLs or file paths.
//!
//! Each key keeps only its last message, so a repeating failure is written once.

use std::collections::HashMap;
use std::fmt::Display;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use windows::Win32::System::SystemInformation::GetLocalTime;

/// Past this, the log moves to diagnostics.old.log and a new one starts.
const MAX_LEN: u64 = 256 * 1024;
/// How much "Copiar diagnóstico" takes from the end of the log.
const COPY_LEN: usize = 32 * 1024;

static LAST: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    taskbar_radio_atlas_bsk::paths::data_dir().map(|d| d.join("diagnostics.log"))
}

fn header() -> String {
    format!(
        "taskbar-radio-atlas-bsk {} | {} | {}",
        env!("CARGO_PKG_VERSION"),
        crate::settings::windows_version(),
        std::env::consts::ARCH
    )
}

/// Marks the start of a session in the log.
pub fn start() {
    write(&format!("--- {}", header()));
}

/// Records `msg` for `key`, unless it is what was last recorded for it.
pub fn event(key: &str, msg: impl Display) {
    let msg = msg.to_string();
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let last = last.get_or_insert_with(HashMap::new);
        if last.get(key) == Some(&msg) {
            return;
        }
        last.insert(key.to_string(), msg.clone());
    }
    write(&format!("[{key}] {msg}"));
}

fn write(line: &str) {
    if cfg!(debug_assertions) {
        eprintln!("{line}");
    }
    let Some(path) = path() else { return };
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LEN) {
        let _ = fs::rename(&path, path.with_extension("old.log"));
    }
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {line}", timestamp());
    }
}

fn timestamp() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// The end of the log, headed by the current versions, for pasting into a report.
/// None if nothing has been logged yet.
pub fn report() -> Option<String> {
    let text = fs::read_to_string(path()?).ok()?;
    Some(format!("{}\n\n{}", header(), tail(&text, COPY_LEN)))
}

/// The last `max` bytes of `text`, starting at a line boundary.
fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    match text[start..].find('\n') {
        Some(i) => &text[start + i + 1..],
        None => &text[start..],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_starts_at_a_line() {
        assert_eq!(tail("aaa\nbbb\nccc\n", 100), "aaa\nbbb\nccc\n");
        assert_eq!(tail("aaa\nbbb\nccc\n", 6), "ccc\n");
        assert_eq!(tail("ééé\nccc\n", 7), "ccc\n");
    }
}
