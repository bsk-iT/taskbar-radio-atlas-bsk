//! WASAPI shared-mode output and render endpoint enumeration.

use windows::core::{Result, HSTRING};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};

use crate::model;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Format {
    pub rate: u32,
    pub channels: u32,
    pub bits: u32,
    pub float: bool,
}

/// A render endpoint. `id` is what `state.json` stores as `output`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub id: String,
    pub label: String,
}

unsafe fn enumerator() -> Result<IMMDeviceEnumerator> {
    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
}

unsafe fn device_id(device: &IMMDevice) -> Result<String> {
    let id = device.GetId()?;
    let text = id.to_string().unwrap_or_default();
    CoTaskMemFree(Some(id.0 as _));
    Ok(text)
}

pub unsafe fn list() -> Result<Vec<Output>> {
    let all = enumerator()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
    (0..all.GetCount()?)
        .map(|i| {
            let device = all.Item(i)?;
            let id = device_id(&device)?;
            let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
            let label = model::clean_text(&name).chars().take(160).collect::<String>();
            Ok(Output { label: if label.is_empty() { id.clone() } else { label }, id })
        })
        .collect()
}

pub unsafe fn default_id() -> Result<String> {
    device_id(&enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole)?)
}

pub struct AudioOutput {
    client: IAudioClient,
    render: IAudioRenderClient,
    volume: IAudioStreamVolume,
    capacity: u32,
    frame: usize,
    gain: f32,
    running: bool,
    pub format: Format,
    pub device_id: String,
}

impl AudioOutput {
    /// Opens `selected`, or the default endpoint when empty. A saved endpoint that is unplugged
    /// falls back to the default instead of failing the station.
    pub unsafe fn open(selected: &str, format: Format) -> Result<Self> {
        let devices = enumerator()?;
        let chosen = (!selected.is_empty())
            .then(|| devices.GetDevice(&HSTRING::from(selected)).ok())
            .flatten()
            .filter(|d| d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE));
        let device = match chosen {
            Some(device) => device,
            None => devices.GetDefaultAudioEndpoint(eRender, eConsole)?,
        };
        let block = format.channels * format.bits / 8;
        let wave = WAVEFORMATEX {
            wFormatTag: if format.float { WAVE_FORMAT_IEEE_FLOAT as u16 } else { WAVE_FORMAT_PCM as u16 },
            nChannels: format.channels as u16,
            nSamplesPerSec: format.rate,
            nAvgBytesPerSec: format.rate * block,
            nBlockAlign: block as u16,
            wBitsPerSample: format.bits as u16,
            cbSize: 0,
        };
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        // One second of buffer absorbs scheduling hiccups; the network queue covers longer gaps.
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            10_000_000,
            0,
            &wave,
            None,
        )?;
        let render = client.GetService()?;
        let volume = client.GetService()?;
        let capacity = client.GetBufferSize()?;
        client.Start()?;
        Ok(Self {
            client,
            render,
            volume,
            capacity,
            frame: block as usize,
            gain: f32::NAN,
            running: true,
            format,
            device_id: device_id(&device)?,
        })
    }

    pub fn frame_bytes(&self) -> usize {
        self.frame
    }

    /// Stream volume is applied by the audio engine, so changes are heard at once instead of after
    /// the buffered second.
    pub unsafe fn set_gain(&mut self, gain: f32) -> Result<()> {
        if gain != self.gain {
            self.volume.SetAllVolumes(&vec![gain; self.format.channels as usize])?;
            self.gain = gain;
        }
        Ok(())
    }

    pub unsafe fn pause(&mut self) -> Result<()> {
        if self.running {
            self.client.Stop()?;
            self.running = false;
        }
        Ok(())
    }

    pub unsafe fn resume(&mut self) -> Result<()> {
        if !self.running {
            self.client.Start()?;
            self.running = true;
        }
        Ok(())
    }

    /// Copies as many whole frames of `pcm` as fit and returns the bytes consumed; 0 means the
    /// buffer is full.
    pub unsafe fn push(&mut self, pcm: &[u8]) -> Result<usize> {
        let wanted = pcm.len() / self.frame;
        let free = (self.capacity - self.client.GetCurrentPadding()?) as usize;
        // Waiting for a quarter buffer of room avoids waking on every engine period.
        if wanted == 0 || free < wanted.min(self.capacity as usize / 4) {
            return Ok(0);
        }
        let count = free.min(wanted);
        let out = self.render.GetBuffer(count as u32)?;
        std::ptr::copy_nonoverlapping(pcm.as_ptr(), out, count * self.frame);
        self.render.ReleaseBuffer(count as u32, 0)?;
        Ok(count * self.frame)
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
