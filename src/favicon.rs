//! Station logos (the original's `radio-favicon`): fetched through the guarded HTTP layer and
//! decoded with WIC into a small premultiplied BGRA image. Nothing from the file is kept but
//! pixels, so metadata and malformed tails never reach the UI.

use std::time::Duration;

use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

use crate::net;

const MAX_BYTES: usize = 1_048_576;
const MAX_DIMENSION: u32 = 1024;

pub struct Logo {
    pub width: u32,
    pub height: u32,
    /// 32 bpp premultiplied BGRA, rows of `width * 4` bytes.
    pub pixels: Vec<u8>,
}

/// Downloads and decodes `url`, scaled to fit `size`×`size` pixels. Blocking; call on a worker.
pub fn fetch(url: &str, size: u32, allow_fake_ip: bool) -> Result<Logo, String> {
    let options = net::Options {
        connect_timeout: Duration::from_secs(4),
        timeout: Duration::from_secs(8),
        max_body: MAX_BYTES,
        https_only: false,
        allow_fake_ip,
        ..Default::default()
    };
    let response = net::get(url, &options).map_err(|e| e.to_string())?;
    if response.status != 200 {
        return Err(format!("HTTP {}", response.status));
    }
    decode(&response.body, size)
}

pub fn decode(bytes: &[u8], size: u32) -> Result<Logo, String> {
    unsafe {
        // A worker thread: joining the multithreaded apartment is harmless if it already did.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let run = || -> windows::core::Result<Logo> {
            let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = factory.CreateStream()?;
            stream.InitializeFromMemory(bytes)?;
            let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
            let frame = decoder.GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h)?;
            if w == 0 || h == 0 || w > MAX_DIMENSION || h > MAX_DIMENSION {
                return Err(windows::core::Error::new(windows::Win32::Foundation::E_INVALIDARG, "image size"));
            }
            let scale = (size as f64 / w.max(h) as f64).min(1.0);
            let (tw, th) = (((w as f64 * scale).round() as u32).max(1), ((h as f64 * scale).round() as u32).max(1));
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(&frame, tw, th, WICBitmapInterpolationModeFant)?;
            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )?;
            let mut pixels = vec![0u8; (tw * th * 4) as usize];
            converter.CopyPixels(std::ptr::null(), tw * 4, &mut pixels)?;
            Ok(Logo { width: tw, height: th, pixels })
        };
        run().map_err(|e| e.message())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2×1 PNG: one opaque red pixel and one transparent pixel.
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0xf4, 0x22, 0x7f, 0x8a, 0x00, 0x00, 0x00,
        0x11, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x9f, 0x81, 0x81, 0x81, 0x01, 0x00,
        0x0c, 0xfc, 0x01, 0xff, 0xfd, 0x2d, 0x77, 0x6d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
        0x60, 0x82,
    ];

    #[test]
    fn decodes_to_premultiplied_bgra_and_rejects_junk() {
        let logo = decode(PNG, 76).expect("png");
        assert_eq!((logo.width, logo.height), (2, 1));
        assert_eq!(&logo.pixels[..4], &[0, 0, 255, 255]);
        assert!(decode(b"not an image", 76).is_err());
        assert!(decode(&PNG[..40], 76).is_err());
    }
}
