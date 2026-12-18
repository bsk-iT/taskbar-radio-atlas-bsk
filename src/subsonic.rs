//! Subsonic/OpenSubsonic client (F12): token auth (md5(password+salt)) against the user's own
//! server (Navidrome, Gonic…), search2 + stream. The password is never stored in plain text:
//! the config keeps a DPAPI-protected blob (user scope) base64'd in state.json.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Station;
use crate::net;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub base: String,
    pub username: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: Option<u64>,
    pub suffix: String,
}

impl Song {
    /// Queue slot for the player: `subsonic:<id>` routes to the Subsonic session.
    pub fn to_station(&self) -> Station {
        Station {
            uuid: self.id.clone(),
            name: self.title.clone(),
            url: format!("subsonic:{}", self.id),
            tags: self.artist.clone(),
            codec: self.suffix.clone(),
            ..Default::default()
        }
    }
}

/// A configured server base: http or https public/LAN host, no trailing path tricks.
pub fn valid_base(base: &str) -> Option<String> {
    let base = base.trim().trim_end_matches('/');
    let (scheme, rest) = base.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || host.contains('@') || base.len() > 500 || base.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return None;
    }
    Some(format!("{base}/"))
}

// ── MD5 (RFC 1321), needed for Subsonic token auth ─────────────────────────────

pub fn md5_hex(data: &[u8]) -> String {
    md5(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, //
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, //
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, //
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) = (0x6745_2301u32, 0xefcd_ab89u32, 0x98ba_dcfeu32, 0x1032_5476u32);
    for chunk in msg.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            m[i] = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for (i, &shift) in S.iter().enumerate() {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            // K[i] = floor(abs(sin(i+1)) * 2^32) per RFC 1321 derivation.
            let k = ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32;
            let tmp = a.wrapping_add(f).wrapping_add(k).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(shift));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, value) in [a0, b0, c0, d0].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    out
}

// ── DPAPI secret protection (user scope, app entropy) ─────────────────────────

const ENTROPY: &[u8] = b"taskbar-radio-atlas-bsk-subsonic-v1";

/// Local repr(C) mirror of the DPAPI DATA_BLOB (cbData + pbData): the windows crate's own type
/// lives under a feature-gated module path we don't want to churn on, and the COM layout is
/// stable. Cast to the functions' expected pointer type at the call sites.
#[repr(C)]
struct Blob {
    cb_data: u32,
    pb_data: *mut u8,
}

fn blob(data: &[u8]) -> Blob {
    Blob { cb_data: data.len() as u32, pb_data: data.as_ptr().cast_mut() }
}

fn copy_blob(blob: &Blob) -> Vec<u8> {
    if blob.pb_data.is_null() || blob.cb_data == 0 {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(blob.pb_data, blob.cb_data as usize).to_vec() }
}

pub fn protect(secret: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Security::Cryptography::CryptProtectData;
    let input = blob(secret);
    let entropy = blob(ENTROPY);
    let mut output = Blob { cb_data: 0, pb_data: std::ptr::null_mut() };
    unsafe {
        CryptProtectData(
            &input as *const Blob as *const _,
            None,
            Some(&entropy as *const Blob as *const _),
            None,
            None,
            0,
            &mut output as *mut Blob as *mut _,
        )
        .map_err(|e| format!("DPAPI proteger falhou: {e}"))?;
    }
    let out = copy_blob(&output);
    unsafe {
        let _ = windows::Win32::Foundation::LocalFree(windows::Win32::Foundation::HLOCAL(output.pb_data.cast()));
    }
    Ok(out)
}

pub fn unprotect(protected: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Security::Cryptography::CryptUnprotectData;
    let input = blob(protected);
    let entropy = blob(ENTROPY);
    let mut output = Blob { cb_data: 0, pb_data: std::ptr::null_mut() };
    unsafe {
        CryptUnprotectData(
            &input as *const Blob as *const _,
            None,
            Some(&entropy as *const Blob as *const _),
            None,
            None,
            0,
            &mut output as *mut Blob as *mut _,
        )
        .map_err(|e| format!("DPAPI desproteger falhou: {e}"))?;
    }
    let out = copy_blob(&output);
    unsafe {
        let _ = windows::Win32::Foundation::LocalFree(windows::Win32::Foundation::HLOCAL(output.pb_data.cast()));
    }
    Ok(out)
}

// ── Base64 (standard alphabet, for the persisted secret blob) ──────────────────

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn b64_decode(text: &str) -> Option<Vec<u8>> {
    // Canonical form only: length multiple of 4, alphabet chars, padding (≤2) only at the end.
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let pad = text.bytes().rev().take_while(|&b| b == b'=').count();
    if pad > 2 {
        return None;
    }
    let body = &text[..text.len() - pad];
    let mut vals = Vec::with_capacity(body.len());
    for c in body.bytes() {
        vals.push(B64.iter().position(|&x| x == c)? as u32);
    }
    let mut padded = vals.clone();
    while !padded.len().is_multiple_of(4) {
        padded.push(0);
    }
    let mut out = Vec::new();
    for chunk in padded.chunks(4) {
        let mut n = 0u32;
        for (i, v) in chunk.iter().enumerate() {
            n |= v << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
    }
    for _ in 0..pad {
        out.pop();
    }
    // Canonical form only: re-encoding must reproduce the input (zero trailing pad bits).
    if b64_encode(&out) != text {
        return None;
    }
    Some(out)
}

// ── REST client ────────────────────────────────────────────────────────────────

pub struct Client {
    config: Config,
    password: Vec<u8>,
}

impl Client {
    /// Build from a config and its DPAPI-protected secret blob (unprotected in memory only).
    pub fn new(config: Config, protected_secret: &[u8]) -> Result<Self, String> {
        Ok(Self { config, password: unprotect(protected_secret)? })
    }

    /// Build from a plain password (CLI validation before protecting).
    pub fn with_password(config: Config, password: &[u8]) -> Self {
        Self { config, password: password.to_vec() }
    }

    fn salt() -> String {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        format!("{:016x}", nanos ^ ((std::process::id() as u64) << 32) ^ nanos.rotate_left(23))
    }

    fn authed_url(&self, endpoint: &str, params: &[(&str, String)]) -> String {
        let salt = Self::salt();
        let mut token_input = self.password.clone();
        token_input.extend_from_slice(salt.as_bytes());
        let token = md5_hex(&token_input);
        let mut url = format!(
            "{}rest/{endpoint}?u={}&t={token}&s={salt}&v=1.16.0&c=taskbar-radio-atlas-bsk&format=json",
            self.config.base,
            crate::api::encode(&self.config.username)
        );
        for (key, value) in params {
            url.push_str(&format!("&{key}={}", crate::api::encode(value)));
        }
        url
    }

    fn options(&self) -> net::Options {
        net::Options {
            connect_timeout: Duration::from_secs(8),
            timeout: Duration::from_secs(20),
            max_body: 4_194_304,
            https_only: false,
            allow_private: true, // the user configured this exact server (LAN is the use case)
            ..Default::default()
        }
    }

    fn get_json(&self, endpoint: &str, params: &[(&str, String)]) -> Result<Value, String> {
        let response = net::get(&self.authed_url(endpoint, params), &self.options()).map_err(|e| e.to_string())?;
        if response.status != 200 {
            return Err(format!("HTTP {}", response.status));
        }
        let body: Value = serde_json::from_slice(&response.body).map_err(|e| e.to_string())?;
        let root = body.get("subsonic-response").cloned().unwrap_or(Value::Null);
        if root.get("status").and_then(Value::as_str) != Some("ok") {
            let message = root["error"]["message"].as_str().unwrap_or("erro do servidor Subsonic");
            return Err(message.to_owned());
        }
        Ok(root)
    }

    pub fn ping(&self) -> Result<(), String> {
        self.get_json("ping", &[]).map(|_| ())
    }

    pub fn search(&self, query: &str, count: usize) -> Result<Vec<Song>, String> {
        let root = self.get_json(
            "search2",
            &[("query", query.to_owned()), ("songCount", count.min(100).to_string()), ("songOffset", "0".into())],
        )?;
        parse_search2(&root)
    }

    /// Direct stream URL for a song id (auth included; the caller downloads with ranges).
    pub fn stream_url(&self, id: &str) -> String {
        self.authed_url("stream", &[("id", id.to_owned())])
    }
}

fn parse_search2(root: &Value) -> Result<Vec<Song>, String> {
    let songs = root["searchResult2"]["song"].as_array().cloned().unwrap_or_default();
    Ok(songs
        .iter()
        .take(100)
        .filter_map(|row| {
            let id = row.get("id").and_then(Value::as_str)?;
            if id.is_empty() || id.len() > 500 {
                return None;
            }
            let text =
                |key: &str| row.get(key).and_then(Value::as_str).unwrap_or("").chars().take(500).collect::<String>();
            Some(Song {
                id: id.to_owned(),
                title: text("title"),
                artist: text("artist"),
                duration_secs: row.get("duration").and_then(Value::as_u64).filter(|d| *d > 0),
                suffix: text("suffix").to_ascii_lowercase(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn md5_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn b64_roundtrip() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", &vec![0u8, 255, 128, 64][..]] {
            assert_eq!(b64_decode(&b64_encode(data)).unwrap(), data);
        }
        assert_eq!(b64_decode("!!not-b64!!"), None);
        assert_eq!(b64_decode("QQ"), None);
        assert_eq!(b64_decode("QQ==QQ"), None);
        assert_eq!(b64_decode("Q==="), None);
        assert_eq!(b64_decode("QQ==").unwrap(), b"A");
        assert_eq!(b64_decode("QR=="), None);
        assert_eq!(b64_decode("QUI=").unwrap(), b"AB");
    }

    #[test]
    fn dpapi_roundtrip() {
        let protected = protect(b"segredo").unwrap();
        assert_ne!(protected, b"segredo");
        assert_eq!(unprotect(&protected).unwrap(), b"segredo");
    }

    #[test]
    fn search2_parse_and_station_slot() {
        let root = json!({"searchResult2":{"song":[
            {"id":"s1","title":"Song","artist":"Singer","duration":213,"suffix":"flac"},
            {"id":"","title":"NoId"}
        ]}});
        let songs = parse_search2(&root).unwrap();
        assert_eq!(songs.len(), 1);
        let station = songs[0].to_station();
        assert_eq!(station.url, "subsonic:s1");
        assert_eq!(station.codec, "flac");
        assert_eq!(station.uuid, "s1");
        assert!(valid_base("http://192.168.1.10:4533").is_some());
        assert!(valid_base("https://music.example.com").is_some());
        assert!(valid_base("ftp://x.example").is_none());
        assert!(valid_base("https://").is_none());
    }
}
