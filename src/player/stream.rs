//! Network side of the player: stream connection, playlist files, ICY metadata and the
//! MP3/MP2/ADTS-AAC/Ogg demuxers that feed the Media Foundation decoders. Media Foundation's own
//! byte-stream handlers cannot open endless, unseekable radio streams (docs/spikes/player.md).

use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use crate::{model, net};

pub type TitleSink = Arc<dyn Fn(String) + Send + Sync>;

const PLAYLIST_LIMIT: u64 = 1 << 20;
const METAINT_LIMIT: usize = 1 << 20;
const TITLE_LIMIT: usize = 512;
/// Bytes skipped without finding an audio frame before the stream counts as unsupported.
const SYNC_LIMIT: usize = 256 * 1024;
const OGG_PACKET_LIMIT: usize = 1 << 20;

pub const UNSUPPORTED: &str = "Formato de áudio não suportado";

/// Opens a station URL, following M3U/PLS playlists to their first stream, like mpv does for the
/// original. ICY metadata is stripped from the returned audio and reported through `title`.
/// `cancel` aborts any stage after the TCP connect, including later reads of the returned stream.
pub fn connect(
    url: &str,
    allow_fake_ip: bool,
    title: TitleSink,
    cancel: Arc<net::Cancel>,
) -> Result<Box<dyn Read + Send>, String> {
    let options = net::Options {
        connect_timeout: Duration::from_secs(10),
        // mpv --network-timeout=30
        timeout: Duration::from_secs(30),
        idle_timeout: Some(Duration::from_secs(30)),
        allow_fake_ip,
        headers: vec![("Icy-MetaData".into(), "1".into())],
        cancel: Some(cancel),
        ..Default::default()
    };
    let mut url = url.to_owned();
    for _ in 0..3 {
        let stream = net::open(&url, &options).map_err(|e| e.to_string())?;
        if !(200..300).contains(&stream.status) {
            return Err(format!("HTTP {}", stream.status));
        }
        let header =
            |name: &str| stream.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
        if is_playlist(&url, header("content-type").unwrap_or("")) {
            let mut text = Vec::new();
            stream.reader.take(PLAYLIST_LIMIT).read_to_end(&mut text).map_err(|e| e.to_string())?;
            url = playlist_entry(&String::from_utf8_lossy(&text))?;
            continue;
        }
        let metaint = header("icy-metaint")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|n| (1..=METAINT_LIMIT).contains(n));
        return Ok(match metaint {
            Some(interval) => Box::new(Icy::new(stream.reader, interval, title)),
            None => stream.reader,
        });
    }
    Err("Playlists aninhadas demais".into())
}

fn is_playlist(url: &str, content_type: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let content_type = content_type.to_ascii_lowercase();
    [".m3u", ".m3u8", ".pls"].iter().any(|ext| path.ends_with(ext))
        || content_type.contains("mpegurl")
        || content_type.contains("pls")
}

/// First absolute HTTP(S) entry of an M3U or PLS file.
fn playlist_entry(text: &str) -> Result<String, String> {
    if text.contains("#EXT-X-") {
        return Err("HLS não é suportado".into());
    }
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('['))
        .map(|line| match line.split_once('=') {
            Some((key, value)) if key.trim().to_ascii_lowercase().starts_with("file") => value.trim(),
            _ => line,
        })
        .find(|entry| {
            let lower = entry.to_ascii_lowercase();
            lower.starts_with("http://") || lower.starts_with("https://")
        })
        .map(str::to_owned)
        .ok_or_else(|| "Playlist da estação está vazia".into())
}

/// Like radio-status.lua's clean_text: control characters removed, at most `limit` UTF-8 bytes
/// without splitting a character.
pub fn clip(raw: &str, limit: usize) -> String {
    let spaced: String = raw.chars().map(|c| if c.is_ascii_control() { ' ' } else { c }).collect();
    let text = model::clean_text(&spaced);
    text[..text.floor_char_boundary(limit)].to_owned()
}

fn clean_title(raw: &str) -> String {
    clip(raw, TITLE_LIMIT)
}

/// Removes SHOUTcast/Icecast metadata blocks (`icy-metaint`) from the audio bytes.
struct Icy {
    source: Box<dyn Read + Send>,
    interval: usize,
    left: usize,
    title: Option<String>,
    sink: TitleSink,
}
impl Icy {
    fn new(source: Box<dyn Read + Send>, interval: usize, sink: TitleSink) -> Self {
        Self { source, interval, left: interval, title: None, sink }
    }
    fn metadata(&mut self) -> io::Result<()> {
        let mut len = [0];
        self.source.read_exact(&mut len)?;
        let mut block = vec![0; len[0] as usize * 16];
        self.source.read_exact(&mut block)?;
        let end = block.iter().position(|&b| b == 0).unwrap_or(block.len());
        // Stations send UTF-8 or Latin-1; Latin-1 bytes map one-to-one onto U+0000..U+00FF.
        let text = match std::str::from_utf8(&block[..end]) {
            Ok(text) => text.to_owned(),
            Err(_) => block[..end].iter().map(|&b| b as char).collect(),
        };
        if let Some(raw) = text.split("StreamTitle='").nth(1).map(|rest| rest.split("';").next().unwrap_or(rest)) {
            let title = clean_title(raw);
            if self.title.as_ref() != Some(&title) {
                self.title = Some(title.clone());
                (self.sink)(title);
            }
        }
        Ok(())
    }
}
impl Read for Icy {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            self.metadata()?;
            self.left = self.interval;
        }
        let cap = out.len().min(self.left);
        let n = self.source.read(&mut out[..cap])?;
        self.left -= n;
        Ok(n)
    }
}

/// Audio bytes handed over by the network thread. A disconnected sender reads as end of stream.
pub struct ChannelReader {
    rx: Receiver<Result<Vec<u8>, String>>,
    chunk: Vec<u8>,
    pos: usize,
}
impl ChannelReader {
    pub fn new(rx: Receiver<Result<Vec<u8>, String>>) -> Self {
        Self { rx, chunk: Vec::new(), pos: 0 }
    }
}
impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos == self.chunk.len() {
            match self.rx.recv() {
                Ok(Ok(chunk)) => {
                    self.chunk = chunk;
                    self.pos = 0;
                }
                Ok(Err(message)) => return Err(io::Error::other(message)),
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.chunk.len() - self.pos);
        out[..n].copy_from_slice(&self.chunk[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    Mp3,
    Mp2,
    Aac,
    Opus,
    Vorbis,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    pub codec: Codec,
    pub rate: u32,
    pub channels: u32,
    pub user_data: Vec<u8>,
}

pub enum Unit {
    /// Decoder setup; precedes the first packet and every format change.
    Config(Config),
    Data(Vec<u8>),
}

pub enum Demuxer<R: Read> {
    Frames(Frames<R>),
    Ogg(Ogg<io::Chain<io::Cursor<Vec<u8>>, R>>),
}
impl<R: Read> Demuxer<R> {
    /// Chooses the container from the first bytes: Ogg pages or MPEG/ADTS frames.
    pub fn new(mut input: R, title: TitleSink) -> io::Result<Self> {
        let mut head = Vec::new();
        fill(&mut input, &mut head, 4)?;
        Ok(if head.starts_with(b"OggS") {
            Self::Ogg(Ogg::new(io::Cursor::new(head).chain(input), title))
        } else {
            Self::Frames(Frames { input, data: head, synced: false, config: None, pending: None, skipped: 0 })
        })
    }
    pub fn unit(&mut self) -> io::Result<Unit> {
        match self {
            Self::Frames(frames) => frames.unit(),
            Self::Ogg(ogg) => ogg.unit(),
        }
    }
}

fn fill(input: &mut impl Read, data: &mut Vec<u8>, n: usize) -> io::Result<()> {
    let mut chunk = [0u8; 8192];
    while data.len() < n {
        let count = input.read(&mut chunk)?;
        if count == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "stream ended"));
        }
        data.extend_from_slice(&chunk[..count]);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame {
    pub codec: Codec,
    pub len: usize,
    pub rate: u32,
    pub channels: u32,
}

/// Parses an MPEG-1/2/2.5 Layer II/III or ADTS AAC frame header.
pub fn frame_header(b: &[u8]) -> Option<Frame> {
    if b.len() < 7 || b[0] != 0xff {
        return None;
    }
    if b[1] & 0xf6 == 0xf0 {
        const RATES: [u32; 13] =
            [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
        let rate = *RATES.get(((b[2] >> 2) & 15) as usize)?;
        let channels = (((b[2] & 1) as u32) << 2) | ((b[3] >> 6) as u32);
        let len = (((b[3] & 3) as usize) << 11) | ((b[4] as usize) << 3) | ((b[5] as usize) >> 5);
        return (len >= 7 && channels != 0).then_some(Frame { codec: Codec::Aac, len, rate, channels });
    }
    if b[1] & 0xe0 != 0xe0 {
        return None;
    }
    let version = (b[1] >> 3) & 3; // 0 = 2.5, 2 = 2, 3 = 1
    let layer = (b[1] >> 1) & 3; // 1 = III, 2 = II
    if version == 1 || !(layer == 1 || layer == 2) {
        return None;
    }
    let rate = [44100, 48000, 32000].get(((b[2] >> 2) & 3) as usize)? / [4, 0, 2, 1][version as usize];
    let index = (b[2] >> 4) as usize;
    let kbps: u32 = match (version == 3, layer) {
        (true, 1) => [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0][index],
        (true, _) => [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0][index],
        (false, _) => [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0][index],
    };
    if kbps == 0 {
        return None;
    }
    let factor = if layer == 1 && version != 3 { 72 } else { 144 };
    let len = (factor * kbps * 1000 / rate + ((b[2] >> 1) & 1) as u32) as usize;
    let codec = if layer == 1 { Codec::Mp3 } else { Codec::Mp2 };
    Some(Frame { codec, len, rate, channels: if b[3] >> 6 == 3 { 1 } else { 2 } })
}

pub struct Frames<R> {
    input: R,
    data: Vec<u8>,
    synced: bool,
    config: Option<Frame>,
    pending: Option<Vec<u8>>,
    skipped: usize,
}
impl<R: Read> Frames<R> {
    fn unit(&mut self) -> io::Result<Unit> {
        if let Some(frame) = self.pending.take() {
            return Ok(Unit::Data(frame));
        }
        loop {
            fill(&mut self.input, &mut self.data, 7)?;
            if let Some(h) = frame_header(&self.data) {
                let same = |n: &Frame| n.codec == h.codec && n.rate == h.rate && n.channels == h.channels;
                let synced = self.synced && self.config.as_ref().is_some_and(|c| c.codec == h.codec);
                // Outside sync, a header only counts when the next frame header follows it.
                fill(&mut self.input, &mut self.data, h.len + if synced { 0 } else { 7 })?;
                if synced || frame_header(&self.data[h.len..]).is_some_and(|n| same(&n)) {
                    self.synced = true;
                    self.skipped = 0;
                    let frame: Vec<u8> = self.data.drain(..h.len).collect();
                    if !self.config.as_ref().is_some_and(same) {
                        self.config = Some(h);
                        self.pending = Some(frame);
                        let user_data = if h.codec == Codec::Aac {
                            // HEAACWAVEINFO tail: ADTS payload, profile "no preference".
                            vec![1, 0, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0]
                        } else {
                            Vec::new()
                        };
                        return Ok(Unit::Config(Config {
                            codec: h.codec,
                            rate: h.rate,
                            channels: h.channels,
                            user_data,
                        }));
                    }
                    return Ok(Unit::Data(frame));
                }
            }
            self.synced = false;
            let skip = self.data[1..].iter().position(|&b| b == 0xff).map_or(self.data.len(), |p| p + 1);
            self.data.drain(..skip);
            self.skipped += skip;
            if self.skipped > SYNC_LIMIT {
                return Err(io::Error::new(io::ErrorKind::InvalidData, UNSUPPORTED));
            }
        }
    }
}

enum Setup {
    None,
    Opus { head: Vec<u8> },
    Vorbis { headers: Vec<Vec<u8>> },
    Ready,
}

/// Ogg Opus/Vorbis. Icecast starts a new chained logical stream for each track, so every
/// beginning-of-stream page restarts header parsing (and refreshes the title from its comments).
pub struct Ogg<R> {
    input: R,
    pending: Vec<u8>,
    drop_partial: bool,
    packets: VecDeque<Vec<u8>>,
    serial: Option<u32>,
    setup: Setup,
    title: TitleSink,
}
impl<R: Read> Ogg<R> {
    fn new(input: R, title: TitleSink) -> Self {
        Self {
            input,
            pending: Vec::new(),
            drop_partial: false,
            packets: VecDeque::new(),
            serial: None,
            setup: Setup::None,
            title,
        }
    }
    fn page(&mut self) -> io::Result<()> {
        let mut head = [0u8; 27];
        self.input.read_exact(&mut head)?;
        if &head[..4] != b"OggS" || head[4] != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid Ogg page"));
        }
        let (continued, first) = (head[5] & 1 != 0, head[5] & 2 != 0);
        let serial = u32::from_le_bytes([head[14], head[15], head[16], head[17]]);
        let mut lacing = vec![0u8; head[26] as usize];
        self.input.read_exact(&mut lacing)?;
        let mut body = vec![0u8; lacing.iter().map(|&n| n as usize).sum()];
        self.input.read_exact(&mut body)?;
        if first {
            self.serial = Some(serial);
            self.pending.clear();
            self.packets.clear();
            self.setup = Setup::None;
        } else if self.serial != Some(serial) {
            // Another multiplexed logical stream, or pages before the first header.
            return Ok(());
        }
        if continued != !self.pending.is_empty() {
            // Joined mid-packet or lost a page: drop the incomplete packet.
            self.drop_partial = continued;
            self.pending.clear();
        }
        let mut at = 0;
        for len in lacing {
            self.pending.extend_from_slice(&body[at..at + len as usize]);
            at += len as usize;
            if self.pending.len() > OGG_PACKET_LIMIT {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Ogg packet too large"));
            }
            if len < 255 {
                let packet = std::mem::take(&mut self.pending);
                if !std::mem::take(&mut self.drop_partial) {
                    self.packets.push_back(packet);
                }
            }
        }
        Ok(())
    }
    fn unit(&mut self) -> io::Result<Unit> {
        loop {
            let Some(packet) = self.packets.pop_front() else {
                self.page()?;
                continue;
            };
            let unsupported = || io::Error::new(io::ErrorKind::InvalidData, UNSUPPORTED);
            match &mut self.setup {
                Setup::Ready => {
                    if !packet.is_empty() {
                        return Ok(Unit::Data(packet));
                    }
                }
                Setup::None if packet.starts_with(b"OpusHead") && packet.len() >= 19 => {
                    // MFT Opus handles channel mapping family 0 (mono/stereo) only.
                    if !(1..=2).contains(&packet[9]) || packet[18] != 0 {
                        return Err(unsupported());
                    }
                    self.setup = Setup::Opus { head: packet };
                }
                Setup::None if packet.starts_with(b"\x01vorbis") && packet.len() >= 16 => {
                    self.setup = Setup::Vorbis { headers: vec![packet] };
                }
                Setup::None => return Err(unsupported()),
                Setup::Opus { head } => {
                    if !packet.starts_with(b"OpusTags") {
                        return Err(unsupported());
                    }
                    (self.title)(comment_title(&packet[8..]));
                    let config = Config {
                        codec: Codec::Opus,
                        rate: 48000,
                        channels: head[9] as u32,
                        user_data: std::mem::take(head),
                    };
                    self.setup = Setup::Ready;
                    return Ok(Unit::Config(config));
                }
                Setup::Vorbis { headers } => {
                    let expected: &[u8] = if headers.len() == 1 { b"\x03vorbis" } else { b"\x05vorbis" };
                    if !packet.starts_with(expected) {
                        return Err(unsupported());
                    }
                    if headers.len() == 1 {
                        (self.title)(comment_title(&packet[7..]));
                    }
                    headers.push(packet);
                    if headers.len() == 3 {
                        let id = &headers[0];
                        let config = Config {
                            codec: Codec::Vorbis,
                            rate: u32::from_le_bytes([id[12], id[13], id[14], id[15]]),
                            channels: id[11] as u32,
                            user_data: xiph_lacing(headers),
                        };
                        self.setup = Setup::Ready;
                        return Ok(Unit::Config(config));
                    }
                }
            }
        }
    }
}

/// `ARTIST - TITLE` from a Vorbis comment block (also used by OpusTags).
fn comment_title(block: &[u8]) -> String {
    let mut fields = Vec::new();
    let mut at = 0usize;
    let take = |at: &mut usize| -> Option<&[u8]> {
        let len = u32::from_le_bytes(block.get(*at..*at + 4)?.try_into().ok()?) as usize;
        let value = block.get(*at + 4..(*at + 4).checked_add(len)?)?;
        *at += 4 + len;
        Some(value)
    };
    if take(&mut at).is_some() {
        let count = block.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        at += 4;
        for _ in 0..count {
            let Some(field) = take(&mut at) else { break };
            fields.push(String::from_utf8_lossy(field).into_owned());
        }
    }
    let tag = |name: &str| {
        fields
            .iter()
            .find_map(|f| f.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| clean_title(v)))
    };
    match (tag("ARTIST"), tag("TITLE")) {
        (Some(artist), Some(title)) if !artist.is_empty() && !title.is_empty() => {
            clean_title(&format!("{artist} - {title}"))
        }
        (artist, title) => title.filter(|t| !t.is_empty()).or(artist).unwrap_or_default(),
    }
}

/// Matroska-style codec private data: count-1, laced sizes of all but the last header, headers.
fn xiph_lacing(headers: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![(headers.len() - 1) as u8];
    for header in &headers[..headers.len() - 1] {
        out.extend(std::iter::repeat_n(255u8, header.len() / 255));
        out.push((header.len() % 255) as u8);
    }
    for header in headers {
        out.extend_from_slice(header);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn sink() -> (TitleSink, Arc<Mutex<Vec<String>>>) {
        let titles = Arc::new(Mutex::new(Vec::new()));
        let seen = titles.clone();
        (Arc::new(move |t| seen.lock().unwrap().push(t)), titles)
    }

    #[test]
    fn icy_metadata_never_reaches_audio() {
        let mut bytes = b"abcd".to_vec();
        bytes.push(2);
        let mut meta = "StreamTitle='Caf\u{e9} - It''s';".as_bytes().to_vec();
        meta.resize(32, 0);
        bytes.extend(meta);
        bytes.extend_from_slice(b"efgh");
        bytes.push(2);
        // Same title in Latin-1: decodes identically, so no second event.
        let mut latin = b"StreamTitle='Caf\xe9 - It''s';".to_vec();
        latin.resize(32, 0);
        bytes.extend(latin);
        bytes.extend_from_slice(b"ijkl");
        bytes.push(0);
        let (title, titles) = sink();
        let mut out = Vec::new();
        Icy::new(Box::new(io::Cursor::new(bytes)), 4, title).read_to_end(&mut out).unwrap();
        assert_eq!(out, b"abcdefghijkl");
        assert_eq!(*titles.lock().unwrap(), ["Café - It''s"]);
    }

    #[test]
    fn frame_headers() {
        let mp3 = frame_header(&[0xff, 0xfb, 0x90, 0x00, 0, 0, 0]).unwrap();
        assert_eq!((mp3.codec, mp3.len, mp3.rate, mp3.channels), (Codec::Mp3, 417, 44100, 2));
        let mp2 = frame_header(&[0xff, 0xfd, 0xa4, 0xc0, 0, 0, 0]).unwrap();
        assert_eq!((mp2.codec, mp2.len, mp2.rate, mp2.channels), (Codec::Mp2, 576, 48000, 1));
        let aac = frame_header(&[0xff, 0xf1, 0x50, 0x80, 0x0d, 0x7f, 0xfc]).unwrap();
        assert_eq!((aac.codec, aac.len, aac.rate, aac.channels), (Codec::Aac, 107, 44100, 2));
        assert!(frame_header(&[0xff, 0xfb, 0xf0, 0, 0, 0, 0]).is_none());
    }

    #[test]
    fn frames_resync_and_report_format_changes() {
        let frame = |b2: u8| {
            let mut f = vec![0xff, 0xfb, b2, 0x00];
            f.resize(frame_header(&[0xff, 0xfb, b2, 0, 0, 0, 0]).unwrap().len, 0x11);
            f
        };
        let mut bytes = b"ID3 junk \xff\x00".to_vec();
        for _ in 0..3 {
            bytes.extend(frame(0x90));
        }
        bytes.extend(frame(0x94)); // 48 kHz
        bytes.extend(frame(0x94));
        let (title, _) = sink();
        let mut demux = Demuxer::new(io::Cursor::new(bytes), title).unwrap();
        let mut seen = Vec::new();
        while let Ok(unit) = demux.unit() {
            seen.push(match unit {
                Unit::Config(c) => format!("config {}", c.rate),
                Unit::Data(d) => format!("data {}", d.len()),
            });
        }
        assert_eq!(seen, ["config 44100", "data 417", "data 417", "data 417", "config 48000", "data 384", "data 384"]);
    }

    #[test]
    fn garbage_is_unsupported() {
        let (title, _) = sink();
        let mut demux = Demuxer::new(io::Cursor::new(vec![b'<'; SYNC_LIMIT + 9000]), title).unwrap();
        assert_eq!(demux.unit().err().unwrap().to_string(), UNSUPPORTED);
    }

    fn page(serial: u32, flags: u8, packets: &[&[u8]]) -> Vec<u8> {
        let mut lacing = Vec::new();
        for p in packets {
            lacing.extend(std::iter::repeat_n(255u8, p.len() / 255));
            lacing.push((p.len() % 255) as u8);
        }
        let mut out = b"OggS\0".to_vec();
        out.push(flags);
        out.extend([0; 8]);
        out.extend(serial.to_le_bytes());
        out.extend([0; 8]);
        out.push(lacing.len() as u8);
        out.extend(lacing);
        for p in packets {
            out.extend_from_slice(p);
        }
        out
    }

    fn tags(fields: &[&str]) -> Vec<u8> {
        let mut out = b"OpusTags".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(b"enc");
        out.extend((fields.len() as u32).to_le_bytes());
        for f in fields {
            out.extend((f.len() as u32).to_le_bytes());
            out.extend(f.as_bytes());
        }
        out
    }

    #[test]
    fn ogg_opus_chains_restart_setup_and_titles() {
        let mut head = b"OpusHead\x01\x02".to_vec();
        head.resize(19, 0);
        let big = vec![7u8; 600];
        let mut bytes = page(1, 2, &[&head]);
        bytes.extend(page(1, 0, &[&tags(&["artist=A", "TITLE=Song"]), b"p1", &big]));
        bytes.extend(page(9, 0, &[b"other stream"]));
        bytes.extend(page(2, 2, &[&head]));
        bytes.extend(page(2, 0, &[&tags(&["TITLE=Next"]), b"p2"]));
        let (title, titles) = sink();
        let mut demux = Demuxer::new(io::Cursor::new(bytes), title).unwrap();
        let mut seen = Vec::new();
        while let Ok(unit) = demux.unit() {
            seen.push(match unit {
                Unit::Config(c) => format!("config {:?} {}", c.codec, c.channels),
                Unit::Data(d) => format!("data {}", d.len()),
            });
        }
        assert_eq!(seen, ["config Opus 2", "data 2", "data 600", "config Opus 2", "data 2"]);
        assert_eq!(*titles.lock().unwrap(), ["A - Song", "Next"]);
    }

    #[test]
    fn playlists() {
        assert!(is_playlist("http://x/a.PLS?x=1", ""));
        assert!(is_playlist("http://x/a", "audio/x-mpegurl"));
        assert!(!is_playlist("http://x/a.mp3", "audio/mpeg"));
        assert_eq!(playlist_entry("[playlist]\nNumberOfEntries=1\nFile1=http://a/b\n").unwrap(), "http://a/b");
        assert_eq!(playlist_entry("#EXTM3U\n#EXTINF:-1,x\nHTTPS://a/c\n").unwrap(), "HTTPS://a/c");
        assert_eq!(playlist_entry("#EXTM3U\n#EXT-X-TARGETDURATION:6\nseg.ts").unwrap_err(), "HLS não é suportado");
        assert_eq!(playlist_entry("#EXTM3U\nrelative.mp3\n").unwrap_err(), "Playlist da estação está vazia");
    }

    #[test]
    fn clip_limits_utf8_bytes_on_char_boundaries() {
        assert_eq!(clip("a\u{7}b  café", 7), "a b caf");
        assert_eq!(clip("a b café", 8), "a b caf");
        assert_eq!(clip("a b café", 9), "a b café");
    }

    #[test]
    fn xiph_lacing_layout() {
        let out = xiph_lacing(&[vec![1; 300], vec![2; 3], vec![3; 2]]);
        assert_eq!(&out[..4], &[2, 255, 45, 3]);
        assert_eq!(out.len(), 4 + 305);
    }
}
