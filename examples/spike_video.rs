//! F13 video-stage spike v2 (throwaway): the SourceReader RGB32 converter rejects every
//! media type here (0xC00D36B4), so prove the decoder-MFT path instead: native H264 samples
//! from the reader -> video decoder MFT -> NV12 frames (app converts NV12->RGB in Rust).
//! Usage: spike_video <file> — CI feeds an ffmpeg-generated muxed test.mp4.

use std::mem::ManuallyDrop;

use windows::core::{Error, GUID, HSTRING, PCWSTR, PROPVARIANT};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

fn hr(e: Error) -> String {
    format!("{} (0x{:08X})", e.message().trim(), e.code().0 as u32)
}

fn fourcc(s: &[u8; 4]) -> GUID {
    let v = u32::from_le_bytes(*s);
    GUID::from_values(v, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71])
}

unsafe fn find_video_decoder(subtype: GUID) -> Result<IMFTransform, String> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
    let mut list = std::ptr::null_mut();
    let mut count = 0;
    MFTEnumEx(
        MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input),
        None,
        &mut list,
        &mut count,
    )
    .map_err(hr)?;
    if count == 0 {
        return Err("no video decoder MFT".into());
    }
    let items = std::slice::from_raw_parts_mut(list, count as usize);
    let result = items[0].as_ref().map_or(Err("codec not found".to_owned()), |a| a.ActivateObject().map_err(hr));
    for item in items {
        drop(item.take());
    }
    CoTaskMemFree(Some(list.cast()));
    result
}

unsafe fn read_native(reader: &IMFSourceReader, index: u32) -> Result<Option<(i64, IMFSample)>, String> {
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
        if let Some(s) = sample {
            return Ok(Some((ts, s)));
        }
    }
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
    let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let native = match unsafe { reader.GetNativeMediaType(video, 0) } {
        Ok(n) => n,
        Err(e) => {
            println!("VPROBE native=ERR {}", hr(e));
            return;
        }
    };
    let subtype = unsafe { native.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
    let frame64 = unsafe { native.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
    println!("VPROBE file={path} open=OK subtype={subtype:?} frame64={frame64:016X}");

    let mft = match unsafe { find_video_decoder(subtype) } {
        Ok(m) => m,
        Err(e) => {
            println!("VPROBE decoder=ERR {e}");
            return;
        }
    };
    println!("VPROBE decoder=OK");
    if let Err(e) = unsafe { mft.SetInputType(0, &native, 0) } {
        println!("VPROBE set_input=ERR {}", hr(e));
        return;
    }
    // Negotiate an uncompressed planar output we can convert ourselves (NV12 first).
    let wanted = [fourcc(b"NV12"), fourcc(b"IYUV"), fourcc(b"YUY2")];
    let mut chosen: Option<IMFMediaType> = None;
    let mut index = 0;
    while let Ok(t) = unsafe { mft.GetOutputAvailableType(0, index) } {
        let st = unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
        println!("VPROBE out_type[{index}]={st:?}");
        if wanted.contains(&st) {
            chosen = Some(t);
            break;
        }
        index += 1;
        if index > 16 {
            break;
        }
    }
    let Some(out_type) = chosen else {
        println!("VPROBE negotiate=ERR no NV12/IYUV/YUY2 output");
        return;
    };
    if let Err(e) = unsafe { mft.SetOutputType(0, &out_type, 0) } {
        println!("VPROBE set_output=ERR {}", hr(e));
        return;
    }
    unsafe {
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    }
    println!("VPROBE negotiate=OK");

    // Output sample/buffer sized from the MFT info.
    let info = match unsafe { mft.GetOutputStreamInfo(0) } {
        Ok(i) => i,
        Err(e) => {
            println!("VPROBE outinfo=ERR {}", hr(e));
            return;
        }
    };
    let own = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0;
    let (out_sample, out_buffer) = match unsafe { (MFCreateSample(), MFCreateMemoryBuffer(info.cbSize.max(65536))) } {
        (Ok(s), Ok(b)) => (s, b),
        _ => {
            println!("VPROBE alloc=ERR");
            return;
        }
    };
    if own {
        let _ = unsafe { out_sample.AddBuffer(&out_buffer) };
    }
    let mut frames = 0u32;
    let mut total_bytes = 0u32;
    let mut read_any = false;
    loop {
        let sample = match unsafe { read_native(&reader, video) } {
            Ok(Some((_ts, s))) => {
                read_any = true;
                s
            }
            Ok(None) => break,
            Err(e) => {
                println!("VPROBE read_native=ERR {e}");
                return;
            }
        };
        if let Err(e) = unsafe { mft.ProcessInput(0, &sample, 0) } {
            println!("VPROBE process_input=ERR {} frames={frames}", hr(e));
            return;
        }
        // Drain outputs after each input (sync MFT, decoder may need several inputs first).
        loop {
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            if own {
                let _ = unsafe { out_buffer.SetCurrentLength(0) };
                out.pSample = ManuallyDrop::new(Some(out_sample.clone()));
            }
            let mut status = 0u32;
            let result = unsafe { mft.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status) };
            let produced = ManuallyDrop::take(&mut out.pSample);
            drop(ManuallyDrop::take(&mut out.pEvents));
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    println!("VPROBE stream_change (renegotiate not in spike)");
                    return;
                }
                Err(e) => {
                    println!("VPROBE process_output=ERR {} frames={frames}", hr(e));
                    return;
                }
            }
            let Some(produced) = produced else { break };
            let buffer = match unsafe { produced.ConvertToContiguousBuffer() } {
                Ok(b) => b,
                Err(e) => {
                    println!("VPROBE frame_buffer=ERR {}", hr(e));
                    return;
                }
            };
            let mut data = std::ptr::null_mut();
            let mut len = 0u32;
            let _ = unsafe { buffer.Lock(&mut data, None, Some(&mut len)) };
            let nonzero = !data.is_null() && len > 0 && unsafe { std::slice::from_raw_parts(data, len as usize) }.iter().take(4096).any(|b| *b != 0);
            let _ = unsafe { buffer.Unlock() };
            frames += 1;
            total_bytes += len;
            println!("VPROBE frame={frames} bytes={len} nonzero={nonzero}");
            if frames >= 5 {
                break;
            }
        }
        if frames >= 5 || !read_any {
            break;
        }
    }
    println!("VPROBE done frames={frames} total_bytes={total_bytes}");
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
