//! Window colours: the BSK themes (obsidian-bright dark, bsk-claro light) chosen by the
//! taskbar's light/dark setting, like the other BSK taskbar apps.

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
    /// Diagonal gradient of the header lettering.
    pub logo: &'static [u32],
}

impl Theme {
    /// Design guide tokens: background = Bg, foreground = Text, accent = Accent,
    /// urgent = Error, favorite = Warning.
    pub fn new(light: bool) -> Self {
        if light {
            Self {
                light,
                background: 0xfcfcfc,
                foreground: 0x1a1a1a,
                accent: 0x6b4fd8,
                urgent: 0xc4314b,
                favorite: 0x8a5d00,
                logo: &[0x9d7aff, 0x6b4fd8, 0x5a3fc0, 0x3d2a8a],
            }
        } else {
            Self {
                light,
                background: 0x1e1e1e,
                foreground: 0xe8e8ec,
                accent: 0x9d7aff,
                urgent: 0xff5570,
                favorite: 0xffc942,
                logo: &[0xf5f5f7, 0xb599ff, 0x9d7aff, 0x7c5cd6, 0x4c3a8a],
            }
        }
    }

    /// The taskbar's light/dark setting (it can differ from the apps' one).
    pub fn system() -> Self {
        let light =
            read_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("SystemUsesLightTheme"))
                == Some(1);
        Self::new(light)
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

/// Linear interpolation between evenly spaced stops (the lettering's gradient).
pub fn gradient(stops: &[u32], t: f64) -> u32 {
    let pos = t.clamp(0.0, 1.0) * (stops.len() - 1) as f64;
    let i = (pos as usize).min(stops.len() - 2);
    mix(stops[i], stops[i + 1], pos - i as f64)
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

    #[test]
    fn gradient_hits_its_stops() {
        let stops = [0x000000, 0xff8040, 0xffffff];
        assert_eq!(gradient(&stops, 0.0), 0x000000);
        assert_eq!(gradient(&stops, 0.5), 0xff8040);
        assert_eq!(gradient(&stops, 1.0), 0xffffff);
        assert_eq!(gradient(&stops, 0.25), 0x804020);
    }
}
