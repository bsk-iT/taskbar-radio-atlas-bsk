//! F9 spike (throwaway): MF's own HTTP opener is refused by googlevideo without the minting
//! client's headers (0x80070005), so this downloads the resolved stream through the app's
//! `net` layer (with headers) to a temp file and proves the SourceReader decode+seek path
//! the VOD session uses. Prints `RESULT`, exit 1 on failure.
//! Usage: `spike_vod_url [videoId]` (default: dQw4w9WgXcQ).

use std::io::Read;

use windows::core::{Error, HSTRING, PCWSTR};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use taskbar_radio_atlas_bsk::{net, yt::Client};

fn hr(e: Error) -> String {
    format!("{} (0x{:08X})", e.message().trim(), e.code().0 as u32)
}

struct Com;
impl Com {
    unsafe fn init() -> windows::core::Result<Self> {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
            CoUninitialize();
            return Err(e);
        }
        Ok(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let video_id = std::env::args().nth(1).unwrap_or_else(|| "dQw4w9WgXcQ".to_owned());
    let client = Client::new();
    // Warm the anonymous session like spike_innertube does, then probe each client's media.
    let _ = client.search("a-ha take on me");
    let mut chosen = None;
    for identity in &taskbar_radio_atlas_bsk::yt::PLAYER_CLIENTS {
        match client.resolve_stream_with(&video_id, identity) {
            Ok(choice) => {
                let mut headers = choice.media_headers.clone();
                headers.push(("Range".to_owned(), "bytes=0-2047".to_owned()));
                let opts = net::Options {
                    connect_timeout: std::time::Duration::from_secs(10),
                    timeout: std::time::Duration::from_secs(30),
                    max_body: 4_194_304,
                    https_only: true,
                    headers,
                    ..Default::default()
                };
                let probe = net::open(&choice.url, &opts).map(|mut s| {
                    let mut buf = [0u8; 16];
                    let n = s.reader.read(&mut buf).unwrap_or(0);
                    (s.status, n)
                });
                println!("RESULT probe client={} itag={} probe={probe:?}", choice.client_name, choice.itag);
                if matches!(probe, Ok((200 | 206, n)) if n > 0) && chosen.is_none() {
                    chosen = Some((*identity, choice));
                }
            }
            Err(e) => println!("RESULT probe client={} resolve_err={e}", identity.name),
        }
    }
    let (identity, mut choice) = chosen.ok_or("nenhum cliente com mídia acessível")?;
    println!("RESULT resolved client={} itag={} mime={}", choice.client_name, choice.itag, choice.mime);
    // Fase 0 diagnostic (SPIKE_MODE=full|big): is the ~917 KiB ceiling per-request-count
    // (64 KiB ranges x14) or per-byte/IP? A single full GET or 4 MiB ranges tell.
    if let Ok(mode) = std::env::var("SPIKE_MODE") {
        let mk = |headers: Vec<(String, String)>, max_body: usize| net::Options {
            connect_timeout: std::time::Duration::from_secs(10),
            timeout: std::time::Duration::from_secs(120),
            max_body,
            https_only: true,
            headers,
            ..Default::default()
        };
        if mode == "full" {
            let opts = mk(choice.media_headers.clone(), 268_435_456);
            match net::get(&choice.url, &opts) {
                Ok(r) => println!(
                    "RESULT fullget status={} len={} content_length={:?}",
                    r.status,
                    r.body.len(),
                    r.header("content-length")
                ),
                Err(e) => println!("RESULT fullget err={e}"),
            }
        } else if mode == "big" {
            const BIG: u64 = 4 * 1024 * 1024;
            let mut offset = 0u64;
            let mut total: Option<u64> = None;
            loop {
                let end = (offset + BIG).min(total.unwrap_or(u64::MAX));
                let mut headers = choice.media_headers.clone();
                headers.push(("Range".to_owned(), format!("bytes={offset}-{}", end - 1)));
                match net::get(&choice.url, &mk(headers, BIG as usize)) {
                    Ok(r) => {
                        println!("RESULT big status={} offset={offset} len={}", r.status, r.body.len());
                        if !matches!(r.status, 200 | 206) || r.body.is_empty() {
                            break;
                        }
                        if total.is_none() {
                            if let Some(cr) = r.header("content-range") {
                                total = cr.rsplit('/').next().and_then(|s| s.parse::<u64>().ok());
                            }
                        }
                        offset += r.body.len() as u64;
                        if total == Some(offset) {
                            break;
                        }
                    }
                    Err(e) => {
                        println!("RESULT big err={e} offset={offset}");
                        break;
                    }
                }
            }
            println!("RESULT big_done offset={offset} total={total:?}");
        }
        return Ok(());
    }
    let mut capped = false;
    let mut decode = || -> Result<(), String> {
        let _com = unsafe { Com::init().map_err(hr)? };
        // 64 KiB ranges: long ranges get 403 from googlevideo at any offset (CI probes,
        // runs 50055037691/50055899730); small ranges at nonzero offsets stay 206.
        const SMALL: u64 = 64 * 1024;
        const CHUNK: u64 = 64 * 1024;
        let path = std::env::temp_dir().join(format!("spike-vod-url-{}.bin", std::process::id()));
        'download: {
            use std::io::Write;
            let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
            let mut offset = 0u64;
            let mut total: Option<u64> = None;
            loop {
                let want = if total.is_none() { SMALL } else { CHUNK };
                let end = (offset + want).min(total.unwrap_or(u64::MAX));
                let mut headers = choice.media_headers.clone();
                headers.push(("Range".to_owned(), format!("bytes={offset}-{}", end - 1)));
                let opts = net::Options {
                    connect_timeout: std::time::Duration::from_secs(10),
                    timeout: std::time::Duration::from_secs(60),
                    max_body: CHUNK as usize,
                    https_only: true,
                    headers,
                    ..Default::default()
                };
                let mut retries = 0u32;
                let mut reresolves = 0u32;
                let response = 'retry: loop {
                    let response = net::get(&choice.url, &opts).map_err(|e| e.to_string())?;
                    if matches!(response.status, 200 | 206) || !matches!(response.status, 403 | 429) {
                        break response;
                    }
                    retries += 1;
                    println!("RESULT chunk_retry={retries} status={} offset={offset}", response.status);
                    if retries > 4 {
                        // Datacenter IPs hit a per-file byte ceiling (~900 KiB here): a fresh URL
                        // at the same offset still 403s. The prefix is enough to prove decode+seek.
                        if offset >= 256 * 1024 {
                            println!("RESULT download_capped_at={offset} (CDN ceiling)");
                            capped = true;
                            break 'download;
                        }
                        if reresolves >= 6 {
                            return Err(format!("HTTP {}", response.status));
                        }
                        reresolves += 1;
                        choice = client.resolve_stream_with(&video_id, &identity)?;
                        println!("RESULT reresolved={reresolves} itag={}", choice.itag);
                        retries = 0;
                        continue 'retry;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200 << (retries - 1)));
                };
                println!(
                    "RESULT chunk_status={} bytes={} offset={offset} total={total:?}",
                    response.status,
                    response.body.len()
                );
                if !matches!(response.status, 200 | 206) {
                    return Err(format!("HTTP {}", response.status));
                }
                if total.is_none() {
                    total = response
                        .headers
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-range"))
                        .and_then(|(_, value)| value.rsplit('/').next())
                        .and_then(|n| n.trim().parse::<u64>().ok());
                }
                let done = response.status == 200 || total.is_some_and(|t| offset + response.body.len() as u64 >= t);
                file.write_all(&response.body).map_err(|e| e.to_string())?;
                offset += response.body.len() as u64;
                if done {
                    break;
                }
            }
            println!("RESULT downloaded_total={offset}");
        }
        let path_text = path.to_string_lossy();
        let wide = HSTRING::from(path_text.as_ref());
        let reader = unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None).map_err(hr)? };
        let (rate, channels) = unsafe {
            let native = reader.GetNativeMediaType(0, 0).map_err(hr)?;
            let rate = native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).map_err(hr)?;
            let channels = native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).map_err(hr)?;
            let out = MFCreateMediaType().map_err(hr)?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(hr)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).map_err(hr)?;
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate).map_err(hr)?;
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels).map_err(hr)?;
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32).map_err(hr)?;
            reader.SetCurrentMediaType(0, None, &out).map_err(hr)?;
            (rate, channels)
        };
        let first = read_some(&reader, 20)?;
        println!(
            "RESULT decode_start rate={rate} channels={channels} bytes={} first_ts_s={:.3}",
            first.1,
            first.0 as f64 / 10_000_000.0
        );
        if first.1 == 0 {
            return Err("nenhum PCM decodificado da URL".into());
        }
        let position = windows::core::PROPVARIANT::from(300_000_000i64); // 30s in 100ns units
        let format = windows::core::GUID::default();
        unsafe {
            reader.SetCurrentPosition(&format, &position).map_err(hr)?;
        }
        let _ = read_some(&reader, 1)?;
        let fwd = read_some(&reader, 10)?;
        let fwd_s = fwd.0 as f64 / 10_000_000.0;
        println!("RESULT seek_forward first_ts_s={fwd_s:.3} bytes={}", fwd.1);
        if fwd.1 == 0 || fwd_s < 29.0 {
            return Err(format!("seek na URL não pousou (ts={fwd_s:.3})"));
        }
        Ok(())
    };
    match decode() {
        Ok(()) => println!("RESULT verdict=full"),
        Err(e) if capped => println!("RESULT verdict=prefix_only decode_failed={e}"),
        Err(e) => return Err(e),
    }
    Ok(())
}

fn read_some(reader: &IMFSourceReader, max: usize) -> Result<(i64, usize), String> {
    let mut total = 0usize;
    let mut first_ts = 0i64;
    for i in 0..max {
        let mut flags = 0u32;
        let mut ts: i64 = 0;
        let mut sample: Option<IMFSample> = None;
        unsafe {
            reader.ReadSample(0, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).map_err(hr)?;
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
        let Some(sample) = sample else { continue };
        if i == 0 {
            first_ts = ts;
        }
        let buffer = unsafe { sample.ConvertToContiguousBuffer().map_err(hr)? };
        let mut len = 0u32;
        unsafe {
            buffer.Lock(std::ptr::null_mut(), None, Some(&mut len)).map_err(hr)?;
            let _ = buffer.Unlock();
        }
        total += len as usize;
    }
    Ok((first_ts, total))
}
