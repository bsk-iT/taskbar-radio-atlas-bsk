extern crate self as windows_core;
use std::{
    ffi::c_void,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
pub use windows::core::*;
use windows::Win32::{
    Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
    Media::{Audio::*, MediaFoundation::*, Multimedia::WAVE_FORMAT_IEEE_FLOAT},
    Networking::WinHttp::*,
    System::Com::*,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn err(s: &str) -> windows::core::Error {
    windows::core::Error::new(HRESULT(0x80004005u32 as i32), s)
}
struct Http {
    session: *mut c_void,
    conn: *mut c_void,
    req: *mut c_void,
}
impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.req);
            let _ = WinHttpCloseHandle(self.conn);
            let _ = WinHttpCloseHandle(self.session);
        }
    }
}
impl Read for Http {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let mut n = 0;
        unsafe {
            WinHttpReadData(self.req, b.as_mut_ptr().cast(), b.len() as u32, &mut n).map_err(std::io::Error::other)?;
        }
        Ok(n as usize)
    }
}
unsafe fn header(h: *mut c_void, name: &str) -> Option<String> {
    let n = wide(name);
    let mut b = [0u16; 4096];
    let mut size = (b.len() * 2) as u32;
    let mut idx = 0;
    WinHttpQueryHeaders(h, WINHTTP_QUERY_CUSTOM, PCWSTR(n.as_ptr()), Some(b.as_mut_ptr().cast()), &mut size, &mut idx)
        .ok()?;
    Some(String::from_utf16_lossy(&b[..size as usize / 2]).trim_end_matches('\0').to_string())
}
fn icy_tcp(host: &str, port: u16, path: &str) -> windows::core::Result<(Box<dyn Read + Send>, Option<usize>, String)> {
    let mut socket = TcpStream::connect((host, port)).map_err(|e| err(&e.to_string()))?;
    socket.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| err(&e.to_string()))?;
    write!(socket,"GET {path} HTTP/1.0\r\nHost: {host}:{port}\r\nIcy-MetaData: 1\r\nUser-Agent: RadioAtlasSpike/1\r\nConnection: close\r\n\r\n").map_err(|e|err(&e.to_string()))?;
    let mut source = BufReader::new(socket);
    let mut line = String::new();
    source.read_line(&mut line).map_err(|e| err(&e.to_string()))?;
    if !line.starts_with("ICY 200 ") && !line.starts_with("ICY 200\r") {
        return Err(err(&format!("unexpected TCP status: {line:?}")));
    }
    let mut interval = None;
    let mut content = String::new();
    let mut size = line.len();
    loop {
        line.clear();
        if source.read_line(&mut line).map_err(|e| err(&e.to_string()))? == 0 {
            return Err(err("EOF in ICY headers"));
        }
        size += line.len();
        if size > 65536 {
            return Err(err("ICY headers exceed 64 KiB"));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("icy-metaint") {
                interval = v.trim().parse::<usize>().ok().filter(|n| *n > 0);
            }
            if k.eq_ignore_ascii_case("content-type") {
                content = v.trim().to_string();
            }
        }
    }
    println!("TCP ICY 200, content-type={content}, icy-metaint={interval:?}");
    Ok((Box::new(source), interval, content))
}
unsafe fn connect(url: &str) -> windows::core::Result<(Box<dyn Read + Send>, Option<usize>, String)> {
    let u: Vec<u16> = url.encode_utf16().collect();
    let mut c = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        dwHostNameLength: u32::MAX,
        dwUrlPathLength: u32::MAX,
        dwExtraInfoLength: u32::MAX,
        ..Default::default()
    };
    WinHttpCrackUrl(&u, 0, &mut c)?;
    let host = String::from_utf16_lossy(std::slice::from_raw_parts(c.lpszHostName.0, c.dwHostNameLength as usize));
    let part = |p: PWSTR, n: u32| {
        if n == 0 || p.0.is_null() {
            String::new()
        } else {
            String::from_utf16_lossy(std::slice::from_raw_parts(p.0, n as usize))
        }
    };
    let path = format!("{}{}", part(c.lpszUrlPath, c.dwUrlPathLength), part(c.lpszExtraInfo, c.dwExtraInfoLength));
    let path = if path.is_empty() { "/".to_string() } else { path };
    let hostw = wide(&host);
    let pathw = wide(&path);
    let session = WinHttpOpen(
        windows::core::w!("RadioAtlasSpike/1"),
        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        PCWSTR::null(),
        PCWSTR::null(),
        0,
    );
    if session.is_null() {
        return Err(windows::core::Error::from_win32());
    }
    let conn = WinHttpConnect(session, PCWSTR(hostw.as_ptr()), c.nPort, 0);
    if conn.is_null() {
        let _ = WinHttpCloseHandle(session);
        return Err(windows::core::Error::from_win32());
    }
    let req = WinHttpOpenRequest(
        conn,
        windows::core::w!("GET"),
        PCWSTR(pathw.as_ptr()),
        PCWSTR::null(),
        PCWSTR::null(),
        std::ptr::null(),
        if c.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) },
    );
    if req.is_null() {
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(session);
        return Err(windows::core::Error::from_win32());
    }
    let h = Http { session, conn, req };
    WinHttpSetTimeouts(session, 10000, 10000, 10000, 10000)?;
    let headers: Vec<u16> = "Icy-MetaData: 1\r\n".encode_utf16().collect();
    WinHttpSendRequest(req, Some(&headers), None, 0, 0, 0)?;
    if let Err(e) = WinHttpReceiveResponse(req, std::ptr::null_mut()) {
        if e.code().0 as u32 == 0x80072f78 && c.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
            println!("WinHTTP rejected response 0x80072F78; trying raw TCP");
            return icy_tcp(&host, c.nPort, &path);
        }
        return Err(e);
    }
    let mut status = 0u32;
    let mut sz = 4;
    let mut idx = 0;
    WinHttpQueryHeaders(
        req,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        PCWSTR::null(),
        Some((&mut status as *mut u32).cast()),
        &mut sz,
        &mut idx,
    )?;
    if status != 200 {
        return Err(err(&format!("HTTP {status}")));
    }
    let interval = header(req, "icy-metaint").and_then(|s| s.parse().ok()).filter(|n| *n > 0);
    let content = header(req, "content-type").unwrap_or_default();
    println!("content-type={content}, icy-metaint={interval:?}");
    Ok((Box::new(HttpSend(h)), interval, content))
}
struct Clean {
    source: Box<dyn Read + Send>,
    interval: Option<usize>,
    left: usize,
    title: String,
}
impl Read for Clean {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if let (Some(interval), 0) = (self.interval, self.left) {
            let mut len = [0];
            self.source.read_exact(&mut len)?;
            let mut m = vec![0; len[0] as usize * 16];
            self.source.read_exact(&mut m)?;
            let s = String::from_utf8_lossy(&m);
            if let Some(t) = s.split("StreamTitle='").nth(1).and_then(|s| s.split("';").next()) {
                if t != self.title {
                    self.title = t.to_string();
                    println!("StreamTitle='{t}'");
                }
            }
            self.left = interval;
        }
        let cap = out.len().min(self.left);
        let n = self.source.read(&mut out[..cap])?;
        if self.interval.is_some() {
            self.left -= n;
        }
        Ok(n)
    }
}
struct ChannelReader {
    rx: mpsc::Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    pos: usize,
}
impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.pos == self.chunk.len() {
            match self.rx.recv() {
                Ok(v) => {
                    self.chunk = v;
                    self.pos = 0
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.chunk.len() - self.pos);
        out[..n].copy_from_slice(&self.chunk[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}
#[derive(Clone, Copy, Debug)]
struct Frame {
    len: usize,
    rate: u32,
    channels: u32,
}
fn frame_header(b: &[u8], aac: bool) -> Option<Frame> {
    if b.len() < 7 {
        return None;
    }
    if aac {
        if b[0] != 0xff || b[1] & 0xf6 != 0xf0 {
            return None;
        }
        let rates = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
        let rate = *rates.get(((b[2] >> 2) & 15) as usize)?;
        let channels = (((b[2] & 1) as u32) << 2) | ((b[3] >> 6) as u32);
        let len = (((b[3] & 3) as usize) << 11) | ((b[4] as usize) << 3) | ((b[5] as usize) >> 5);
        if len < 7 || channels == 0 {
            return None;
        }
        Some(Frame { len, rate, channels })
    } else {
        if b[0] != 0xff || b[1] & 0xe0 != 0xe0 {
            return None;
        }
        let version = (b[1] >> 3) & 3;
        let layer = (b[1] >> 1) & 3;
        if version == 1 || layer != 1 {
            return None;
        }
        let idx = (b[2] >> 4) as usize;
        let rates = [44100, 48000, 32000];
        let rate = *rates.get(((b[2] >> 2) & 3) as usize)?
            / if version == 3 {
                1
            } else if version == 2 {
                2
            } else {
                4
            };
        let br = if version == 3 {
            [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0][idx]
        } else {
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0][idx]
        };
        if br == 0 {
            return None;
        }
        let len = ((if version == 3 { 144 } else { 72 }) * br * 1000 / rate + ((b[2] >> 1) & 1) as u32) as usize;
        Some(Frame { len, rate, channels: if b[3] >> 6 == 3 { 1 } else { 2 } })
    }
}
struct Frames {
    source: ChannelReader,
    data: Vec<u8>,
    aac: bool,
    synced: bool,
}
impl Frames {
    fn fill(&mut self, n: usize) -> windows::core::Result<()> {
        while self.data.len() < n {
            let mut b = [0u8; 8192];
            let count = self.source.read(&mut b).map_err(|e| err(&e.to_string()))?;
            if count == 0 {
                return Err(err("stream ended"));
            }
            self.data.extend_from_slice(&b[..count]);
        }
        Ok(())
    }
    fn next(&mut self) -> windows::core::Result<(Frame, Vec<u8>)> {
        loop {
            self.fill(7)?;
            if let Some(h) = frame_header(&self.data, self.aac) {
                self.fill(h.len + if self.synced { 0 } else { 7 })?;
                if self.synced
                    || frame_header(&self.data[h.len..], self.aac)
                        .is_some_and(|n| n.rate == h.rate && n.channels == h.channels)
                {
                    self.synced = true;
                    return Ok((h, self.data.drain(..h.len).collect()));
                }
            }
            self.synced = false;
            self.data.drain(..1);
        }
    }
}
struct Ogg {
    source: ChannelReader,
    pending: Vec<u8>,
    packets: std::collections::VecDeque<Vec<u8>>,
    serial: Option<u32>,
}
impl Ogg {
    fn next(&mut self) -> windows::core::Result<Vec<u8>> {
        loop {
            if let Some(p) = self.packets.pop_front() {
                return Ok(p);
            }
            let mut head = [0u8; 27];
            self.source.read_exact(&mut head).map_err(|e| err(&e.to_string()))?;
            if &head[..4] != b"OggS" || head[4] != 0 {
                return Err(err("invalid Ogg page"));
            }
            let serial = u32::from_le_bytes(head[14..18].try_into().unwrap());
            if self.serial.is_some_and(|s| s != serial) {
                return Err(err("chained or multiplexed Ogg stream"));
            }
            self.serial = Some(serial);
            if (head[5] & 1 != 0) != (!self.pending.is_empty()) {
                return Err(err("missing Ogg packet continuation"));
            }
            let mut lacing = vec![0u8; head[26] as usize];
            self.source.read_exact(&mut lacing).map_err(|e| err(&e.to_string()))?;
            for len in lacing {
                let old = self.pending.len();
                self.pending.resize(old + len as usize, 0);
                self.source.read_exact(&mut self.pending[old..]).map_err(|e| err(&e.to_string()))?;
                if len < 255 {
                    self.packets.push_back(std::mem::take(&mut self.pending));
                }
            }
        }
    }
}
enum Packets {
    Frames(Frames),
    Ogg(Ogg),
}
impl Packets {
    fn next(&mut self) -> windows::core::Result<Vec<u8>> {
        match self {
            Self::Frames(f) => Ok(f.next()?.1),
            Self::Ogg(o) => o.next(),
        }
    }
}
unsafe fn decoder(subtype: GUID) -> windows::core::Result<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Audio, guidSubtype: subtype };
    let mut p = std::ptr::null_mut();
    let mut n = 0;
    MFTEnumEx(
        MFT_CATEGORY_AUDIO_DECODER,
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input),
        None,
        &mut p,
        &mut n,
    )?;
    println!("MFT {subtype:?}: {n}");
    if n == 0 {
        return Err(err("no matching MFT"));
    }
    let items = std::slice::from_raw_parts_mut(p, n as usize);
    let result = items[0].as_ref().unwrap().ActivateObject();
    for item in items {
        drop(item.take());
    }
    CoTaskMemFree(Some(p.cast()));
    result
}
unsafe fn output_type(mft: &IMFTransform) -> windows::core::Result<IMFMediaType> {
    let mut i = 0;
    let mut pcm = None;
    loop {
        let t = match mft.GetOutputAvailableType(0, i) {
            Ok(t) => t,
            Err(_) => break,
        };
        let subtype = t.GetGUID(&MF_MT_SUBTYPE)?;
        if subtype == MFAudioFormat_Float {
            mft.SetOutputType(0, &t, 0)?;
            return Ok(t);
        }
        if subtype == MFAudioFormat_PCM && t.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0) == 16 {
            pcm = Some(t);
        }
        i += 1;
    }
    let t = pcm.ok_or_else(|| err("no float or PCM16 MFT output"))?;
    mft.SetOutputType(0, &t, 0)?;
    Ok(t)
}
unsafe fn sample(data: &[u8]) -> windows::core::Result<IMFSample> {
    let s = MFCreateSample()?;
    let b = MFCreateMemoryBuffer(data.len() as u32)?;
    let mut p = std::ptr::null_mut();
    b.Lock(&mut p, None, None)?;
    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    b.Unlock()?;
    b.SetCurrentLength(data.len() as u32)?;
    s.AddBuffer(&b)?;
    Ok(s)
}
struct AudioOutput {
    client: IAudioClient,
    render: IAudioRenderClient,
    capacity: u32,
    channels: usize,
    bits: u32,
}
impl AudioOutput {
    unsafe fn new(device: &IMMDevice, format: &IMFMediaType) -> windows::core::Result<Self> {
        let channels = format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
        let rate = format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
        let bits = format.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)?;
        let float = format.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_Float;
        println!("output: {rate} Hz {channels} channels {bits} bits float={float}");
        let block = channels * bits / 8;
        let wave = WAVEFORMATEX {
            wFormatTag: if float { WAVE_FORMAT_IEEE_FLOAT as u16 } else { WAVE_FORMAT_PCM as u16 },
            nChannels: channels as u16,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * block,
            nBlockAlign: block as u16,
            wBitsPerSample: bits as u16,
            cbSize: 0,
        };
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            10_000_000,
            0,
            &wave,
            None,
        )?;
        let render = client.GetService()?;
        let capacity = client.GetBufferSize()?;
        client.Start()?;
        Ok(Self { client, render, capacity, channels: channels as usize, bits })
    }
    unsafe fn write(&self, data: &[u8], deadline: Instant) -> windows::core::Result<()> {
        let width = (self.bits / 8) as usize;
        let frame = width * self.channels;
        let mut pos = 0;
        while pos + frame <= data.len() && Instant::now() < deadline {
            let free = self.capacity - self.client.GetCurrentPadding()?;
            if free == 0 {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            let count = (free as usize).min((data.len() - pos) / frame);
            let out = self.render.GetBuffer(count as u32)?;
            if self.bits == 32 {
                for i in 0..count * self.channels {
                    let at = pos + i * 4;
                    let v = f32::from_le_bytes(data[at..at + 4].try_into().unwrap()) * 0.3;
                    std::ptr::copy_nonoverlapping(v.to_le_bytes().as_ptr(), out.add(i * 4), 4);
                }
            } else {
                for i in 0..count * self.channels {
                    let at = pos + i * 2;
                    let v = (i16::from_le_bytes(data[at..at + 2].try_into().unwrap()) as f32 * 0.3) as i16;
                    std::ptr::copy_nonoverlapping(v.to_le_bytes().as_ptr(), out.add(i * 2), 2);
                }
            }
            self.render.ReleaseBuffer(count as u32, 0)?;
            pos += count * frame;
        }
        Ok(())
    }
}
unsafe fn devices() -> windows::core::Result<IMMDeviceEnumerator> {
    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
}
unsafe fn list(en: &IMMDeviceEnumerator) -> windows::core::Result<()> {
    let all = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
    for i in 0..all.GetCount()? {
        let d = all.Item(i)?;
        let p = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?;
        println!("{i}: {p}");
    }
    Ok(())
}
unsafe fn run() -> windows::core::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    let en = devices()?;
    if args.first().map(String::as_str) == Some("--list-devices") {
        return list(&en);
    }
    let mut url = args.first().ok_or_else(|| err("usage: spike_player <url> [--seconds N] [--device I]"))?.clone();
    let seconds =
        args.windows(2).find(|a| a[0] == "--seconds").and_then(|a| a[1].parse::<u64>().ok()).unwrap_or(10).min(10);
    let index = args.windows(2).find(|a| a[0] == "--device").and_then(|a| a[1].parse::<u32>().ok());
    let start = Instant::now();
    let (mut http, mut interval, mut content) = connect(&url)?;
    if url.to_ascii_lowercase().split('?').next().unwrap_or("").ends_with(".pls")
        || url.to_ascii_lowercase().split('?').next().unwrap_or("").ends_with(".m3u")
        || content.contains("mpegurl")
        || content.contains("scpls")
    {
        let mut text = String::new();
        http.take(1024 * 1024).read_to_string(&mut text).map_err(|e| err(&e.to_string()))?;
        url = text
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                let v = l.split_once('=').map(|(_, v)| v.trim()).unwrap_or(l);
                if v.starts_with("http://") || v.starts_with("https://") {
                    Some(v)
                } else {
                    None
                }
            })
            .next()
            .ok_or_else(|| err("playlist has no HTTP entry"))?
            .to_string();
        println!("playlist -> {url}");
        (http, interval, content) = connect(&url)?;
    }
    let hint = if content.to_ascii_lowercase().contains("ogg") {
        "audio/ogg"
    } else if content.to_ascii_lowercase().contains("aacp") {
        "audio/aacp"
    } else if content.to_ascii_lowercase().contains("aac") {
        "audio/aac"
    } else {
        "audio/mpeg"
    };
    let (tx, rx) = mpsc::sync_channel(32);
    let source = Clean { source: http, interval, left: interval.unwrap_or(usize::MAX), title: String::new() };
    thread::spawn(move || {
        let mut src = source;
        loop {
            let mut b = vec![0; 8192];
            match src.read(&mut b) {
                Ok(0) => break,
                Ok(n) => {
                    b.truncate(n);
                    if tx.send(b).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    eprintln!("stream read: {e}");
                    break;
                }
            }
        }
    });
    MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    let aac = hint.contains("aac");
    let channel = ChannelReader { rx, chunk: Vec::new(), pos: 0 };
    let mut extra = None;
    let (mut source, header, first_frame, subtype) = if hint == "audio/ogg" {
        let _ = decoder(MFAudioFormat_Vorbis);
        let mut ogg =
            Ogg { source: channel, pending: Vec::new(), packets: std::collections::VecDeque::new(), serial: None };
        let head = ogg.next()?;
        if !head.starts_with(b"OpusHead") || head.len() < 19 {
            return Err(err("Ogg stream is not Opus or lacks OpusHead"));
        }
        let channels = head[9] as u32;
        if channels == 0 || channels > 2 {
            return Err(err("unsupported Opus channel mapping"));
        }
        let tags = ogg.next()?;
        if !tags.starts_with(b"OpusTags") {
            return Err(err("missing OpusTags"));
        }
        extra = Some(head);
        let first = ogg.next()?;
        (Packets::Ogg(ogg), Frame { len: first.len(), rate: 48000, channels }, first, MFAudioFormat_Opus)
    } else {
        let mut f = Frames { source: channel, data: Vec::new(), aac, synced: false };
        let (header, first) = f.next()?;
        (Packets::Frames(f), header, first, if aac { MFAudioFormat_AAC } else { MFAudioFormat_MP3 })
    };
    println!("input: {header:?}");
    let transform = decoder(subtype)?;
    let input = MFCreateMediaType()?;
    input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    input.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
    input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, header.rate)?;
    input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, header.channels)?;
    if let Some(data) = extra {
        input.SetBlob(&MF_MT_USER_DATA, &data)?;
    }
    if aac {
        input.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 1)?;
        input.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0xfe)?;
        input.SetBlob(&MF_MT_USER_DATA, &[1, 0, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
    }
    transform.SetInputType(0, &input, 0)?;
    let mut format = output_type(&transform)?;
    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
    let device = if let Some(i) = index {
        en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?.Item(i)?
    } else {
        en.GetDefaultAudioEndpoint(eRender, eConsole)?
    };
    let mut audio = AudioOutput::new(&device, &format)?;
    let mut next = Some(first_frame);
    let mut deadline = None;
    loop {
        if deadline.is_some_and(|d: Instant| Instant::now() >= d) {
            break;
        }
        let data = if let Some(f) = next.take() { f } else { source.next()? };
        transform.ProcessInput(0, &sample(&data)?, 0)?;
        loop {
            let info = transform.GetOutputStreamInfo(0)?;
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
                let s = MFCreateSample()?;
                let b = MFCreateMemoryBuffer(info.cbSize.max(65536))?;
                s.AddBuffer(&b)?;
                out.pSample = std::mem::ManuallyDrop::new(Some(s));
            }
            let mut status = 0;
            let result = transform.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status);
            let s = std::mem::ManuallyDrop::take(&mut out.pSample);
            drop(std::mem::ManuallyDrop::take(&mut out.pEvents));
            if let Err(e) = result {
                if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT {
                    break;
                }
                if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                    format = output_type(&transform)?;
                    audio = AudioOutput::new(&device, &format)?;
                    continue;
                }
                return Err(e);
            }
            if let Some(s) = s {
                let b = s.ConvertToContiguousBuffer()?;
                let mut p = std::ptr::null_mut();
                let mut n = 0;
                b.Lock(&mut p, None, Some(&mut n))?;
                if n > 0 {
                    if deadline.is_none() {
                        println!("first audio: {:.3} s", start.elapsed().as_secs_f64());
                        deadline = Some(Instant::now() + Duration::from_secs(seconds));
                    }
                    audio.write(std::slice::from_raw_parts(p, n as usize), deadline.unwrap())?;
                }
                b.Unlock()?;
            }
        }
    }
    audio.client.Stop()?;
    Ok(())
}
struct HttpSend(Http);
unsafe impl Send for HttpSend {}
impl Read for HttpSend {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}
fn main() {
    if let Err(e) = unsafe { run() } {
        eprintln!("error HRESULT 0x{:08X}: {}", e.code().0 as u32, e);
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn icy_metadata_never_reaches_audio() {
        let mut bytes = b"abcd".to_vec();
        bytes.push(2);
        let mut meta = b"StreamTitle='Track';".to_vec();
        meta.resize(32, 0);
        bytes.extend(meta);
        bytes.extend_from_slice(b"efgh");
        bytes.push(0);
        bytes.extend_from_slice(b"ijkl");
        bytes.push(0);
        let mut source =
            Clean { source: Box::new(std::io::Cursor::new(bytes)), interval: Some(4), left: 4, title: String::new() };
        let mut out = Vec::new();
        source.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"abcdefghijkl");
        assert_eq!(source.title, "Track");
    }
    #[test]
    fn identifies_real_frame_headers() {
        let mp3 = frame_header(&[0xff, 0xfb, 0x90, 0x00, 0, 0, 0], false).unwrap();
        assert_eq!((mp3.len, mp3.rate, mp3.channels), (417, 44100, 2));
        let aac = frame_header(&[0xff, 0xf1, 0x50, 0x80, 0x0d, 0x7f, 0xfc], true).unwrap();
        assert_eq!((aac.len, aac.rate, aac.channels), (107, 44100, 2));
        assert!(frame_header(&[0xff, 0xfb, 0xf0, 0, 0, 0, 0], false).is_none());
    }
}
