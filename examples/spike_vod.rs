//! F8 spike (throwaway, `docs/spikes/vod.md`): can `IMFSourceReader` decode and seek a finite
//! file (MP4/WebM for VOD tracks, FLAC for lossless addons)? The live-radio path never answered
//! this — its demux+MFT pipeline exists because SourceReader refused the infinite stream (F0).
//!
//! Usage: `spike_vod <file.mp4|file.flac|https://...mp4> [--seek-seconds N]`
//! Prints `RESULT` lines and exits 1 on the first failure, like the other spikes. A URL is
//! downloaded through the app's guarded `net` layer to a temp file first (SourceReader wants a
//! seekable source; the app would stream from the ByteStream wrapper instead).

use std::time::{Duration, Instant};

use windows::core::{Error, Result, HSTRING, PCWSTR};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use taskbar_radio_atlas_bsk::net;

fn hr(e: Error) -> String {
    format!("{} (0x{:08X})", e.message().trim(), e.code().0 as u32)
}

struct Com;
impl Com {
    unsafe fn init() -> Result<Self> {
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

fn run() -> std::result::Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let source = args.first().ok_or_else(|| "usage: spike_vod <file|url> [--seek-seconds N]".to_string())?.clone();
    let seek_secs =
        args.windows(2).find(|a| a[0] == "--seek-seconds").and_then(|a| a[1].parse::<u64>().ok()).unwrap_or(5);
    let path =
        if source.starts_with("http://") || source.starts_with("https://") { download(&source)? } else { source };
    let started = Instant::now();
    let _com = unsafe { Com::init().map_err(hr)? };
    let wide = HSTRING::from(&path);
    let reader = unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None).map_err(hr)? };
    println!("RESULT open_ms={}", started.elapsed().as_millis());

    // Float PCM out, negotiated from the native type's rate/channels.
    let (rate, channels) = unsafe {
        let native = reader.GetNativeMediaType(0, 0).map_err(hr)?;
        let rate = native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).map_err(hr)?;
        let channels = native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).map_err(hr)?;
        let subtype = native.GetGUID(&MF_MT_SUBTYPE).map_err(hr)?;
        println!("RESULT native_subtype={subtype:?} rate={rate} channels={channels}");
        let out = MFCreateMediaType().map_err(hr)?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(hr)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).map_err(hr)?;
        out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate).map_err(hr)?;
        out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels).map_err(hr)?;
        out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32).map_err(hr)?;
        reader.SetCurrentMediaType(0, None, &out).map_err(hr)?;
        (rate, channels)
    };

    let first = read_some(&reader, 50)?;
    println!(
        "RESULT decode_start samples={} bytes={} first_ts_s={:.3}",
        first.samples,
        first.bytes,
        first.first_ts as f64 / 10_000_000.0
    );
    if first.bytes == 0 {
        return Err("nenhum PCM decodificado".into());
    }

    // Seek forward, then back: timestamps must follow the seek point.
    seek(&reader, seek_secs)?;
    let fwd = read_some(&reader, 10)?;
    let fwd_s = fwd.first_ts as f64 / 10_000_000.0;
    println!("RESULT seek_forward target_s={seek_secs} first_ts_s={fwd_s:.3} bytes={}", fwd.bytes);
    if fwd.bytes == 0 || fwd_s < seek_secs.saturating_sub(1) as f64 {
        return Err(format!("seek para frente não pousou (ts={fwd_s:.3})"));
    }
    seek(&reader, 1)?;
    let back = read_some(&reader, 10)?;
    let back_s = back.first_ts as f64 / 10_000_000.0;
    println!("RESULT seek_back target_s=1 first_ts_s={back_s:.3} bytes={}", back.bytes);
    if back.bytes == 0 || back_s >= fwd_s {
        return Err(format!("seek de volta não pousou (ts={back_s:.3})"));
    }
    println!("RESULT ok rate={rate} channels={channels} total_ms={}", started.elapsed().as_millis());
    Ok(())
}

struct Reads {
    samples: usize,
    bytes: usize,
    first_ts: i64,
}

fn read_some(reader: &IMFSourceReader, max: usize) -> std::result::Result<Reads, String> {
    let mut out = Reads { samples: 0, bytes: 0, first_ts: 0 };
    while out.samples < max {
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
        if out.samples == 0 {
            out.first_ts = ts;
        }
        let buffer = unsafe { sample.ConvertToContiguousBuffer().map_err(hr)? };
        let mut data = std::ptr::null_mut();
        let mut len = 0u32;
        unsafe {
            buffer.Lock(&mut data, None, Some(&mut len)).map_err(hr)?;
        }
        out.bytes += len as usize;
        let _ = unsafe { buffer.Unlock() };
        out.samples += 1;
    }
    Ok(out)
}

fn seek(reader: &IMFSourceReader, seconds: u64) -> std::result::Result<(), String> {
    // SourceReader positions are in 100ns units. MF_TIME_FORMAT_100NS_UNIT as a literal GUID
    // (00000002-0000-0010-8000-00AA00389B71); the constant is not exported by windows 0.58 here.
    let position = windows::core::PROPVARIANT::from((seconds * 10_000_000) as i64);
    let format = windows::core::GUID { data1: 2, data2: 0, data3: 0x10, data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71] };
    println!("RESULT seeking_to_s={seconds}");
    unsafe {
        reader.SetCurrentPosition(&format, &position).map_err(hr)?;
    }
    println!("RESULT seek_call_returned");
    // Drain the sample still stamped before the seek point, like players do after a flush.
    let drain = read_some(reader, 1)?;
    println!("RESULT seek_drain samples={} first_ts_s={:.3}", drain.samples, drain.first_ts as f64 / 10_000_000.0);
    Ok(())
}

fn download(url: &str) -> std::result::Result<String, String> {
    let opts = net::Options {
        connect_timeout: Duration::from_secs(10),
        timeout: Duration::from_secs(120),
        max_body: 256 * 1024 * 1024,
        https_only: false,
        ..Default::default()
    };
    let response = net::get(url, &opts).map_err(|e| e.to_string())?;
    if response.status != 200 {
        return Err(format!("HTTP {}", response.status));
    }
    let ext = url
        .rsplit(['?', '#'])
        .next()
        .and_then(|u| u.rsplit('.').next())
        .filter(|e| e.len() <= 5 && e.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or("bin");
    let path = std::env::temp_dir().join(format!("spike-vod-{}.{ext}", std::process::id()));
    std::fs::write(&path, &response.body).map_err(|e| e.to_string())?;
    println!("RESULT downloaded_bytes={} to={}", response.body.len(), path.display());
    Ok(path.to_string_lossy().into_owned())
}
