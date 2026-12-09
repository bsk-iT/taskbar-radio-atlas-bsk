//! Per-user data locations, the Windows counterparts of the original's XDG directories.

use std::path::PathBuf;

/// `%LOCALAPPDATA%\taskbar-radio-atlas-bsk`, or `None` when the variable is missing.
pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("taskbar-radio-atlas-bsk"))
}

/// Favorites, history, volume and output (`state.json`, same schema as the original).
pub fn state_file() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("state.json"))
}

/// World, country and artwork caches.
pub fn cache_dir() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("cache"))
}
