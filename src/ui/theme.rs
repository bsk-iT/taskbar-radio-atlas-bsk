//! Window colours (docs/spec/ui.md §6) from the Windows app theme and accent colour.

use windows::core::w;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

use super::globe::GlobeTheme;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub light: bool,
    pub background: u32,
    pub foreground: u32,
    pub accent: u32,
    pub urgent: u32,
    pub favorite: u32,
}

impl Theme {
    pub fn new(light: bool, accent: u32) -> Self {
        if light {
            Self { light, background: 0xf3f3f3, foreground: 0x1b1b1b, accent, urgent: 0xc42b1c, favorite: 0x8a6100 }
        } else {
            Self {
                light,
                background: 0x16161b,
                foreground: 0xd8d8de,
                // Windows' own dark-mode accents are lighter shades; dark accents vanish on black.
                accent: mix(accent, 0xffffff, 0.3),
                urgent: 0xff7b72,
                favorite: 0xf2c94c,
            }
        }
    }

    /// The current Windows settings: app light/dark mode and the accent colour.
    pub fn system() -> Self {
        let light =
            read_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("AppsUseLightTheme"))
                .is_none_or(|v| v != 0);
        Self::new(light, system_accent())
    }

    pub fn globe(&self) -> GlobeTheme {
        if self.light {
            GlobeTheme::light(self.accent)
        } else {
            GlobeTheme::dark(self.accent)
        }
    }

    pub fn map_background(&self) -> u32 {
        if self.light {
            0xe7e6e1
        } else {
            0x090a0c
        }
    }

    /// Row/button fills: the original's Style.selectedFillFor / hoverFillFor.
    pub fn selected_fill(&self) -> u32 {
        mix(self.background, mix(self.foreground, self.accent, 0.5), 0.16)
    }
    pub fn hover_fill(&self) -> u32 {
        mix(self.background, self.foreground, 0.07)
    }
    pub fn control_fill(&self) -> u32 {
        mix(self.background, self.foreground, 0.05)
    }
}

/// The Windows accent colour as 0xRRGGBB.
pub fn system_accent() -> u32 {
    // DWM stores it as 0xAABBGGRR.
    read_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"))
        .map(|abgr| ((abgr & 0xff) << 16) | (abgr & 0xff00) | ((abgr >> 16) & 0xff))
        .unwrap_or(0x0078d4)
}

/// `a` moved `t` of the way to `b`, per channel.
pub fn mix(a: u32, b: u32, t: f64) -> u32 {
    let channel = |shift: u32| {
        let (x, y) = (((a >> shift) & 255) as f64, ((b >> shift) & 255) as f64);
        ((x + (y - x) * t).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn read_dword(key: windows::core::PCWSTR, value: windows::core::PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = 4u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    status.is_ok().then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_blends_each_channel() {
        assert_eq!(mix(0x000000, 0xffffff, 0.5), 0x808080);
        assert_eq!(mix(0x102030, 0x102030, 0.7), 0x102030);
        assert_eq!(mix(0xff0000, 0x0000ff, 1.0), 0x0000ff);
    }
}
