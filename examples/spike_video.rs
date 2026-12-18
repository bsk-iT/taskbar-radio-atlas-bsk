//! F13 video-stage spike (throwaway): can IMFSourceReader open a muxed MP4, select the
//! video stream, negotiate RGB32 output and deliver decoded frames (plus seek)?
//! Usage: spike_video <file> — CI feeds an ffmpeg-generated test.mp4 (testsrc + sine).

use windows::core::{Error, GUID, HSTRING, PCWSTR, PROPVARIANT};
use windows::Win32::Media::MediaFoundation::*;

fn hr(e: Error) -> String {
    format!("{} (0x{:08X})", e.message().trim(), e.code().0 as u32)
}

fn guid_short(g: &GUID) -> String {
    format!("{g:?}")
}

fn probe(path: &str) {
    let wide = HSTRING::from(path);
    let reader = match unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None) } {
        Ok(r) => r,
        Err(e) => {
            println!("VPROBE file={path} open=ERR {}", hr(e));
            return;
        }
    };
    println!("VPROBE file={path} open=OK");
    for index in [0u32, MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32] {
        match unsafe { reader.GetNativeMediaType(index, 0) } {
            Ok(mt) => {
                let major = unsafe { mt.GetGUID(&MF_MT_MAJOR_TYPE) }.unwrap_or_default();
                let subtype = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
                let w = unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
                println!(
                    "VPROBE stream={index} major={} subtype={} frame64={:016X}",
                    guid_short(&major),
                    guid_short(&subtype),
                    w
                );
            }
            Err(e) => println!("VPROBE stream={index} native=ERR {}", hr(e)),
        }
    }
    let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let native = unsafe { reader.GetNativeMediaType(video, 0) };
    let Ok(native) = native else { return };
    let frame64 = unsafe { native.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
    let width = (frame64 >> 32) as u32;
    let height = (frame64 & 0xFFFF_FFFF) as u32;
    let out = match unsafe { MFCreateMediaType() } {
        Ok(o) => o,
        Err(e) => {
            println!("VPROBE create_out=ERR {}", hr(e));
            return;
        }
    };
    // The windows crate's MFVideoFormat_RGB32 (0x16-...) is wrong in this version; build 'BGR2' by hand.
    let rgb32 =
        GUID::from_values(0x3232_4742, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
    println!("VPROBE rgb32_guid={} manual={}", guid_short(&MFVideoFormat_RGB32), guid_short(&rgb32));
    // Full type recipe (the minimal one was rejected even with the right GUID).
    unsafe {
        let _ = out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
        let _ = out.SetGUID(&MF_MT_SUBTYPE, &rgb32);
        let _ = out.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64);
        let ratio = native.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
        if ratio != 0 {
            let _ = out.SetUINT64(&MF_MT_FRAME_RATE, ratio);
        }
        let _ = out.SetUINT32(&MF_MT_INTERLACE_MODE, 2); // progressive
        let _ = out.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
        let _ = out.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1);
        let _ = out.SetUINT32(&MF_MT_SAMPLE_SIZE, width.saturating_mul(height).saturating_mul(4));
        let _ = out.SetUINT32(&MF_MT_DEFAULT_STRIDE, (-((width as i32) * 4)) as u32);
        let _ = out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1);
    }
    match unsafe { reader.SetCurrentMediaType(video, None, &out) } {
        Ok(()) => println!("VPROBE set_rgb32=OK {width}x{height}"),
        Err(e) => {
            println!("VPROBE set_rgb32=ERR {}", hr(e));
            return;
        }
    }
    for n in 0..5 {
        match unsafe { read_frame(&reader, video) } {
            Ok(Some((ts, len, nonzero))) => println!("VPROBE frame{n} ts={ts} bytes={len} nonzero={nonzero}"),
            Ok(None) => {
                println!("VPROBE frame{n} EOF");
                break;
            }
            Err(e) => {
                println!("VPROBE frame{n} read=ERR {e}");
                return;
            }
        }
    }
    let pos = PROPVARIANT::from(10_000_000i64);
    let fmt = windows::core::GUID::default();
    match unsafe { reader.SetCurrentPosition(&fmt, &pos) } {
        Ok(()) => match unsafe { read_frame(&reader, video) } {
            Ok(Some((ts, len, _))) => println!("VPROBE seek=OK ts={ts} bytes={len}"),
            Ok(None) => println!("VPROBE seek=EOF"),
            Err(e) => println!("VPROBE seek_read=ERR {e}"),
        },
        Err(e) => println!("VPROBE seek=ERR {}", hr(e)),
    }
}

unsafe fn read_frame(reader: &IMFSourceReader, index: u32) -> Result<Option<(i64, u32, bool)>, String> {
    loop {
        let mut flags = 0u32;
        let mut ts: i64 = 0;
        let mut sample: Option<IMFSample> = None;
        reader
            .ReadSample(index, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
            .map_err(hr)?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
        let Some(sample) = sample else { continue };
        let buffer = sample.ConvertToContiguousBuffer().map_err(hr)?;
        let mut data = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut data, None, Some(&mut len)).map_err(hr)?;
        let nonzero = if data.is_null() || len == 0 {
            false
        } else {
            std::slice::from_raw_parts(data, len as usize).iter().take(4096).any(|b| *b != 0)
        };
        let _ = buffer.Unlock();
        return Ok(Some((ts, len, nonzero)));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: spike_video <file>");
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
