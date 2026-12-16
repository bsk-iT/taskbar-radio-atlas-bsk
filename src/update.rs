//! Update check against GitHub Releases (once a day, throttled by `state.json`): fetch the latest
//! release, compare versions, and let the caller surface it. Downloading/verifying the exe happens
//! outside this module; `SHA256SUMS.txt` is published next to it by the release workflow.

use std::time::Duration;

use serde_json::Value;

use crate::net;
use crate::state::StateStore;

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub exe_url: String,
    pub sha_url: Option<String>,
}

fn parse_release(body: &[u8]) -> Option<Release> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let tag = value.get("tag_name")?.as_str()?.to_owned();
    let assets = value.get("assets")?.as_array()?;
    let url_of = |name: Option<&str>| -> Option<String> {
        assets
            .iter()
            .find(|a| match (a.get("name").and_then(Value::as_str), name) {
                (Some(n), Some(want)) => n == want,
                (Some(n), None) => n.ends_with(".exe"),
                _ => false,
            })
            .and_then(|a| a.get("browser_download_url")?.as_str().map(str::to_owned))
    };
    let exe_url = url_of(Some("taskbar-radio-atlas-bsk.exe")).or_else(|| url_of(None))?;
    Some(Release { tag, exe_url, sha_url: url_of(Some("SHA256SUMS.txt")) })
}

fn version_parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().unwrap_or(0)
        })
        .collect()
}

/// Numeric dotted compare (`0.10.0 > 0.2.0`); missing parts count as zero.
pub fn is_newer(current: &str, tag: &str) -> bool {
    let (a, b) = (version_parts(current), version_parts(tag));
    let len = a.len().max(b.len());
    for i in 0..len {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if y != x {
            return y > x;
        }
    }
    false
}

/// The listed hash for `filename` in a `sha256sum`-format file, lowercased.
pub fn parse_sha256sums(text: &str, filename: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let hash = fields.next()?;
        let name = fields.next()?.trim_start_matches('*');
        (name == filename && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

/// Check once a day (state stamp); on success stores today's stamp and reports a newer release
/// when there is one. Network errors leave the stamp alone so the next launch retries.
pub fn maybe_check(store: &StateStore) -> Result<Option<Release>, String> {
    let today = crate::player::record::today_utc();
    let state = store.load().map_err(|e| e.to_string())?;
    if state.update_checked == today {
        return Ok(None);
    }
    let opts = net::Options {
        connect_timeout: Duration::from_secs(4),
        timeout: Duration::from_secs(12),
        max_body: 262_144,
        https_only: true,
        ..Default::default()
    };
    let url = "https://api.github.com/repos/bsk-iT/taskbar-radio-atlas-bsk/releases/latest";
    let response = net::get(url, &opts).map_err(|e| e.to_string())?;
    if response.status != 200 {
        return Err(format!("GitHub respondeu HTTP {}", response.status));
    }
    let release = parse_release(&response.body).ok_or("Resposta do GitHub inválida")?;
    store.set_update_checked(&today).map_err(|e| e.to_string())?;
    Ok(is_newer(env!("CARGO_PKG_VERSION"), &release.tag).then_some(release))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_release_picks_exe_and_sums() {
        let body = br#"{"tag_name":"v0.3.0","assets":[
            {"name":"SHA256SUMS.txt","browser_download_url":"https://x/SHA256SUMS.txt"},
            {"name":"taskbar-radio-atlas-bsk.exe","browser_download_url":"https://x/app.exe"}]}"#;
        let release = parse_release(body).unwrap();
        assert_eq!(release.tag, "v0.3.0");
        assert_eq!(release.exe_url, "https://x/app.exe");
        assert_eq!(release.sha_url.as_deref(), Some("https://x/SHA256SUMS.txt"));
    }

    #[test]
    fn version_compare_is_numeric() {
        assert!(is_newer("0.2.0", "v0.10.0"));
        assert!(is_newer("0.2.0", "0.2.1"));
        assert!(!is_newer("0.2.0", "v0.2.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("1.0", "v1.0.1"));
    }

    #[test]
    fn sums_parse() {
        let text = "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789  taskbar-radio-atlas-bsk.exe\n00  other.txt\n";
        assert_eq!(
            parse_sha256sums(text, "taskbar-radio-atlas-bsk.exe").as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
        );
        assert_eq!(parse_sha256sums(text, "missing.exe"), None);
    }
}
