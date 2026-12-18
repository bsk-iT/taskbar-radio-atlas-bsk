//! Fase 0 diagnostic: can IMFSourceReader open/decode/seek a COMPLETE WebM/Opus file
//! (the shape every itag251 YouTube download lands as)? F8 proved MP4/FLAC synthetics;
//! WebM was only ever probed truncated over HTTP. Usage: spike_webm <file...>.

use windows::core::{Error, HSTRING, PCWSTR, PROPVARIANT};
use windows::Win32::Media::MediaFoundation::*;

fn hr(e: Error) -> String {
    format!("{} (0x{:08X})", e.message().trim(), e.code().0 as u32)
}

fn probe(path: &str) {
    let wide = HSTRING::from(path);
    let reader = match unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None) } {
        Ok(r) => r,
        Err(e) => {
            println!("PROBE file={path} open=ERR {e}", e = hr(e));
            return;
        }
    };
    let mut line = format!("PROBE file={path} open=OK");
    if let Ok(p) = unsafe { reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION) } {
        let base = &p as *const PROPVARIANT as *const u8;
        let vt = unsafe { std::ptr::read_unaligned(base.cast::<u16>()) };
        let hns = unsafe {
            match vt {
                20 => std::ptr::read_unaligned(base.add(8).cast::<i64>()).max(0) as u64,
                21 => std::ptr::read_unaligned(base.add(8).cast::<u64>()),
                _ => 0,
            }
        };
        line.push_str(&format!(" duration_hns={hns}"));
    }
    match unsafe { reader.GetNativeMediaType(0, 0) } {
        Ok(native) => {
            let rate = unsafe { native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
            let ch = unsafe { native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(0);
            line.push_str(&format!(" native=OK rate={rate} ch={ch}"));
            if let Ok(out) = unsafe { MFCreateMediaType() } {
                let _ = unsafe { out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio) };
                let _ = unsafe { out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float) };
                let _ = unsafe { out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate) };
                let _ = unsafe { out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, ch) };
                let _ = unsafe { out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32) };
                match unsafe { reader.SetCurrentMediaType(0, None, &out) } {
                    Ok(()) => line.push_str(" setfloat=OK"),
                    Err(e) => line.push_str(&format!(" setfloat=ERR {}", hr(e))),
                }
            }
        }
        Err(e) => line.push_str(&format!(" native=ERR {}", hr(e))),
    }
    println!("{line}");

    let mut samples = 0u32;
    let mut bytes = 0usize;
    loop {
        match unsafe { read_sample(&reader) } {
            Ok(Some((_ts, data))) => {
                samples += 1;
                bytes += data.len();
                if samples >= 20 {
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                println!("PROBE file={path} read=ERR after={samples} {e}");
                return;
            }
        }
    }
    println!("PROBE file={path} read=OK samples={samples} bytes={bytes}");

    // Seek to 1s and read one more sample (what the seekbar does).
    let pos = PROPVARIANT::from(10_000_000i64);
    let fmt = windows::core::GUID::default();
    match unsafe { reader.SetCurrentPosition(&fmt, &pos) } {
        Ok(()) => match unsafe { read_sample(&reader) } {
            Ok(Some(_)) => println!("PROBE file={path} seek=OK"),
            Ok(None) => println!("PROBE file={path} seek=EOF"),
            Err(e) => println!("PROBE file={path} seek_read=ERR {e}"),
        },
        Err(e) => println!("PROBE file={path} seek=ERR {}", hr(e)),
    }
}

unsafe fn read_sample(reader: &IMFSourceReader) -> Result<Option<(i64, Vec<u8>)>, String> {
    loop {
        let mut flags = 0u32;
        let mut ts: i64 = 0;
        let mut sample: Option<IMFSample> = None;
        reader
            .ReadSample(0, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
            .map_err(hr)?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
        let Some(sample) = sample else { continue };
        let buffer = sample.ConvertToContiguousBuffer().map_err(hr)?;
        let mut data = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut data, None, Some(&mut len)).map_err(hr)?;
        let bytes = if data.is_null() || len == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data, len as usize).to_vec()
        };
        let _ = buffer.Unlock();
        return Ok(Some((ts, bytes)));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: spike_webm <file...>");
        std::process::exit(2);
    }
    unsafe {
        let _ = MFStartup(0x0002_0000, 0);
    }
    for path in &args {
        probe(path);
    }
    unsafe {
        let _ = MFShutdown();
    }
}
