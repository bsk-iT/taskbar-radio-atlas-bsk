//! Media Foundation decoder transforms (MFT) fed directly with demuxed packets.

use std::mem::ManuallyDrop;

use windows::core::{Error, Result, GUID};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

use super::output::Format;
use super::stream::{Codec, Config};

/// Error text for the player's failure detail.
pub fn hr(e: Error) -> String {
    format!("{} (0x{:08X})", e.message().trim(), e.code().0 as u32)
}

pub struct Decoder {
    mft: IMFTransform,
    pub format: Format,
    out: Option<(IMFSample, IMFMediaBuffer)>,
    time: i64,
}

impl Decoder {
    pub unsafe fn new(config: &Config) -> Result<Self> {
        let subtype = match config.codec {
            Codec::Mp3 => MFAudioFormat_MP3,
            Codec::Mp2 => MFAudioFormat_MPEG,
            Codec::Aac => MFAudioFormat_AAC,
            Codec::Opus => MFAudioFormat_Opus,
            Codec::Vorbis => MFAudioFormat_Vorbis,
        };
        let mft = find(subtype)?;
        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        input.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, config.rate)?;
        input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, config.channels)?;
        if !config.user_data.is_empty() {
            input.SetBlob(&MF_MT_USER_DATA, &config.user_data)?;
        }
        if config.codec == Codec::Aac {
            input.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 1)?;
            input.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0xfe)?;
        }
        mft.SetInputType(0, &input, 0)?;
        let format = negotiate(&mft)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        Ok(Self { mft, format, out: None, time: 0 })
    }

    /// Decodes one packet and hands every PCM block to `sink`.
    pub unsafe fn decode(
        &mut self,
        packet: &[u8],
        mut sink: impl FnMut(&[u8], Format) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        let input = sample(packet).map_err(hr)?;
        // The Vorbis MFT rejects samples without timing; only continuity matters for a live stream.
        const DURATION: i64 = 200_000;
        input.SetSampleTime(self.time).map_err(hr)?;
        input.SetSampleDuration(DURATION).map_err(hr)?;
        self.time += DURATION;
        for attempt in 0..2 {
            match self.mft.ProcessInput(0, &input, 0) {
                Ok(()) => break,
                Err(e) if e.code() == MF_E_NOTACCEPTING && attempt == 0 => self.drain(&mut sink)?,
                Err(e) => return Err(hr(e)),
            }
        }
        self.drain(&mut sink)
    }

    unsafe fn drain(
        &mut self,
        sink: &mut impl FnMut(&[u8], Format) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        loop {
            let info = self.mft.GetOutputStreamInfo(0).map_err(hr)?;
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            let own = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0;
            if own {
                let size = info.cbSize.max(65536);
                if self.out.as_ref().is_none_or(|(_, b)| b.GetMaxLength().unwrap_or(0) < size) {
                    let buffer = MFCreateMemoryBuffer(size).map_err(hr)?;
                    let s = MFCreateSample().map_err(hr)?;
                    s.AddBuffer(&buffer).map_err(hr)?;
                    self.out = Some((s, buffer));
                }
                let (s, buffer) = self.out.as_ref().unwrap();
                buffer.SetCurrentLength(0).map_err(hr)?;
                out.pSample = ManuallyDrop::new(Some(s.clone()));
            }
            let mut status = 0;
            let result = self.mft.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status);
            let produced = ManuallyDrop::take(&mut out.pSample);
            drop(ManuallyDrop::take(&mut out.pEvents));
            match result {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.format = negotiate(&self.mft).map_err(hr)?;
                    continue;
                }
                Err(e) => return Err(hr(e)),
                Ok(()) => {}
            }
            // Some decoders (FLAC) answer S_OK with nothing instead of NEED_MORE_INPUT.
            let Some(produced) = produced else { return Ok(()) };
            let buffer = produced.ConvertToContiguousBuffer().map_err(hr)?;
            let mut data = std::ptr::null_mut();
            let mut len = 0;
            buffer.Lock(&mut data, None, Some(&mut len)).map_err(hr)?;
            let result =
                if len > 0 { sink(std::slice::from_raw_parts(data, len as usize), self.format) } else { Ok(()) };
            let _ = buffer.Unlock();
            result?;
            if len == 0 {
                return Ok(());
            }
        }
    }
}

unsafe fn find(subtype: GUID) -> Result<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Audio, guidSubtype: subtype };
    let mut list = std::ptr::null_mut();
    let mut count = 0;
    MFTEnumEx(
        MFT_CATEGORY_AUDIO_DECODER,
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input),
        None,
        &mut list,
        &mut count,
    )?;
    if count == 0 {
        return Err(Error::new(MF_E_TOPO_CODEC_NOT_FOUND, "Decodificador não disponível neste Windows"));
    }
    let items = std::slice::from_raw_parts_mut(list, count as usize);
    let result = items[0].as_ref().map_or(Err(MF_E_TOPO_CODEC_NOT_FOUND.into()), |a| a.ActivateObject());
    for item in items {
        drop(item.take());
    }
    CoTaskMemFree(Some(list.cast()));
    result
}

/// Picks float output, else 16-bit PCM, and returns the negotiated format.
unsafe fn negotiate(mft: &IMFTransform) -> Result<Format> {
    let mut pcm = None;
    let mut index = 0;
    while let Ok(t) = mft.GetOutputAvailableType(0, index) {
        let subtype = t.GetGUID(&MF_MT_SUBTYPE)?;
        if subtype == MFAudioFormat_Float {
            pcm = Some(t);
            break;
        }
        if pcm.is_none() && subtype == MFAudioFormat_PCM && t.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(0) == 16
        {
            pcm = Some(t);
        }
        index += 1;
    }
    let t = pcm.ok_or_else(|| Error::new(MF_E_INVALIDMEDIATYPE, "no float or PCM16 decoder output"))?;
    mft.SetOutputType(0, &t, 0)?;
    Ok(Format {
        rate: t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?,
        channels: t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?,
        bits: t.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)?,
        float: t.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_Float,
    })
}

unsafe fn sample(data: &[u8]) -> Result<IMFSample> {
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
