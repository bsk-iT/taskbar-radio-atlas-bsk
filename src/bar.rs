//! What the taskbar shows (BarWidget.qml): an equalizer icon, plus the playing station's short
//! name, and the tooltip text. GDI draws the text as grayscale coverage, turned into
//! premultiplied alpha for the layered widget; the bars are filled directly.

use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, UpdateLayeredWindow, HICON, ICONINFO, ULW_ALPHA};

const NAME_CHARS: usize = 20;
const BARS: usize = 4;
/// Icon box at 96 DPI: four 3 px bars with 2 px gaps, 14 px tall.
const BAR_W: f32 = 3.0;
const BAR_GAP: f32 = 2.0;
const BAR_BOX_H: f32 = 14.0;

/// The player as the taskbar sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub running: bool,
    pub stopped: bool,
    pub paused: bool,
    pub muted: bool,
    pub volume: u8,
    /// The current station has produced audio (false while connecting).
    pub loaded: bool,
    /// Stream title, else the station name.
    pub title: String,
    pub name: String,
    pub error: String,
}

impl State {
    /// Sound is coming out (the original's "active" button).
    pub fn active(&self) -> bool {
        self.running && !self.stopped && !self.paused && self.error.is_empty()
    }

    /// Audio is actually playing: active and past the connection.
    pub fn sounding(&self) -> bool {
        self.active() && self.loaded
    }
}

/// The station's name, shortened, while something is loaded; None when stopped.
pub fn label(state: &State) -> Option<String> {
    if !state.running || state.stopped {
        return None;
    }
    let name = state.name.trim();
    if name.is_empty() {
        return None;
    }
    Some(if name.chars().count() > NAME_CHARS {
        format!("{}…", name.chars().take(NAME_CHARS - 1).collect::<String>().trim_end())
    } else {
        name.to_owned()
    })
}

/// BarWidget.qml tooltipText, in pt-BR.
pub fn tooltip(state: &State) -> String {
    if state.running && state.stopped {
        return "Rádio parada".into();
    }
    if !state.running {
        return "Abrir o Radio Atlas".into();
    }
    let prefix = if !state.error.is_empty() {
        format!("{}: ", state.error)
    } else if state.paused {
        "Rádio pausada: ".into()
    } else {
        "Tocando: ".into()
    };
    let title: String = state.title.chars().map(|c| if c.is_control() { ' ' } else { c }).take(120).collect();
    let level = if state.muted { "mudo".into() } else { format!("{}%", state.volume) };
    format!("{prefix}{} · {level}", title.trim())
}

/// Bar heights (0–1) for the icon: moving while sound plays (`frame` advances ~8 times a
/// second), frozen while connecting, paused or failed, low when stopped.
pub fn levels(state: &State, frame: u32) -> [f32; BARS] {
    if !state.running || state.stopped {
        // A short, uneven skyline: still an equalizer, but plainly at rest.
        return [0.3, 0.5, 0.4, 0.25];
    }
    if !state.sounding() {
        return [0.45, 0.85, 0.6, 0.35];
    }
    const SPEED: [f32; BARS] = [1.0, 1.37, 0.83, 1.19];
    const PHASE: [f32; BARS] = [0.0, 1.9, 3.7, 5.3];
    let t = frame as f32 * 0.55;
    std::array::from_fn(|i| 0.25 + 0.75 * (0.5 + 0.5 * (t * SPEED[i] + PHASE[i]).sin()))
}

/// Pixel rects (x, y, w, h) of the bars, left edge at `x`, centred in `height`.
fn bar_rects(x: i32, height: i32, scale: f32, levels: [f32; BARS]) -> [(i32, i32, i32, i32); BARS] {
    let w = (BAR_W * scale).round().max(2.0) as i32;
    let gap = (BAR_GAP * scale).round().max(1.0) as i32;
    let box_h = (BAR_BOX_H * scale).round() as i32;
    let bottom = (height + box_h) / 2;
    std::array::from_fn(|i| {
        let h = ((levels[i].clamp(0.0, 1.0) * box_h as f32).round() as i32).max(w.min(box_h));
        (x + i as i32 * (w + gap), bottom - h, w, h)
    })
}

fn icon_width(scale: f32) -> i32 {
    let w = (BAR_W * scale).round().max(2.0) as i32;
    let gap = (BAR_GAP * scale).round().max(1.0) as i32;
    w * BARS as i32 + gap * (BARS as i32 - 1)
}

/// Fills the bars opaque `rgb` into a premultiplied BGRA buffer.
fn paint_bars(pixels: &mut [u32], width: i32, height: i32, rects: &[(i32, i32, i32, i32)], rgb: u32) {
    for &(x, y, w, h) in rects {
        for row in y.max(0)..(y + h).min(height) {
            for col in x.max(0)..(x + w).min(width) {
                pixels[(row * width + col) as usize] = 0xFF00_0000 | (rgb & 0x00FF_FFFF);
            }
        }
    }
}

/// Draws the widget into `hwnd` and returns its pixel size, or (0, 0) when it could not.
pub unsafe fn draw(hwnd: HWND, state: &State, frame: u32, dpi: u32, height: i32, colors: (u32, u32)) -> (i32, i32) {
    let scale = dpi.clamp(96, 768) as f32 / 96.0;
    let text_font = font(w!("Segoe UI"), -(12.0 * scale).round() as i32);
    let dc = CreateCompatibleDC(None);
    let label = label(state);
    let pad = (6.0 * scale).round() as i32;
    let gap = (7.0 * scale).round() as i32;
    let icon_w = icon_width(scale);
    let text_w = label.as_deref().map_or(0, |l| extent(dc, text_font, l).cx);
    let width = pad * 2 + icon_w + if text_w > 0 { gap + text_w } else { 0 };
    let height = height.clamp(1, 512);
    let runs = [Run { text: label.as_deref().unwrap_or(""), font: text_font, x: pad + icon_w + gap, slot: 1 }];
    let mut painted = false;
    if let Some((bitmap, pixels)) = bitmap(dc, &runs, [colors.0, colors.1], width, height, true) {
        paint_bars(pixels, width, height, &bar_rects(pad, height, scale, levels(state, frame)), colors.0);
        let old = SelectObject(dc, bitmap);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        painted = UpdateLayeredWindow(
            hwnd,
            None,
            None,
            Some(&SIZE { cx: width, cy: height }),
            dc,
            Some(&POINT::default()),
            None,
            Some(&blend),
            ULW_ALPHA,
        )
        .is_ok();
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap);
    }
    let _ = DeleteObject(text_font);
    let _ = DeleteDC(dc);
    if painted {
        (width, height)
    } else {
        (0, 0)
    }
}

/// The equalizer (still) as a tray icon of `size` pixels.
pub unsafe fn icon(size: i32, state: &State, rgb: u32) -> Option<HICON> {
    let size = size.clamp(16, 128);
    let dc = CreateCompatibleDC(None);
    let scale = size as f32 / 16.0;
    let color = bitmap(dc, &[], [rgb, rgb], size, size, false).map(|(bitmap, pixels)| {
        let x = (size - icon_width(scale)) / 2;
        // The tray icon does not animate: a playing station shows the paused shape.
        let still = State { paused: true, ..state.clone() };
        paint_bars(pixels, size, size, &bar_rects(x, size, scale, levels(&still, 0)), rgb);
        bitmap
    });
    let mask_bits = [0u8; 2048];
    let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
    let result = color.and_then(|color| {
        CreateIconIndirect(&ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color })
            .ok()
    });
    let _ = DeleteObject(mask);
    if let Some(color) = color {
        let _ = DeleteObject(color);
    }
    let _ = DeleteDC(dc);
    result
}

struct Run<'a> {
    text: &'a str,
    font: HFONT,
    x: i32,
    slot: usize,
}

unsafe fn extent(dc: HDC, font: HFONT, text: &str) -> SIZE {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let old = SelectObject(dc, font);
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
    SelectObject(dc, old);
    size
}

/// Draws each run in its own primary colour, so one grayscale-antialiased pass yields one
/// coverage channel per slot, then maps the coverage to `colors` as premultiplied alpha.
/// Returns the bitmap and its pixels, which live as long as the bitmap.
unsafe fn bitmap<'a>(
    dc: HDC,
    runs: &[Run],
    colors: [u32; 2],
    width: i32,
    height: i32,
    clickable: bool,
) -> Option<(HBITMAP, &'a mut [u32])> {
    if width <= 0 || width > 4096 || height <= 0 || height > 512 {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        let _ = DeleteObject(bitmap);
        return None;
    }
    let old = SelectObject(dc, bitmap);
    std::ptr::write_bytes(bits, 0, (width * height * 4) as usize);
    SetBkMode(dc, TRANSPARENT);
    for run in runs.iter().filter(|r| !r.text.is_empty()) {
        let wide: Vec<u16> = run.text.encode_utf16().collect();
        let previous = SelectObject(dc, run.font);
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
        // COLORREF is 0x00BBGGRR: slot 0 lands in the DIB's red byte, slot 1 in green.
        SetTextColor(dc, COLORREF(0xFF << (run.slot.min(1) * 8)));
        let _ = TextOutW(dc, run.x, (height - size.cy) / 2, &wide);
        SelectObject(dc, previous);
    }
    let _ = GdiFlush();
    let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (width * height) as usize);
    for pixel in pixels.iter_mut() {
        let coverage = [(*pixel >> 16) & 255, (*pixel >> 8) & 255];
        let alpha = coverage[0].max(coverage[1]);
        let channel = |shift: u32| {
            coverage.iter().zip(colors).map(|(c, rgb)| c * ((rgb >> shift) & 255) / 255).sum::<u32>().min(alpha)
        };
        // Alpha 1 keeps transparent pixels clickable on the layered widget.
        *pixel = if alpha == 0 && clickable {
            0x0100_0000
        } else {
            (alpha << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
        };
    }
    SelectObject(dc, old);
    Some((bitmap, pixels))
}

unsafe fn font(face: PCWSTR, height: i32) -> HFONT {
    let mut lf = LOGFONTW {
        lfHeight: height,
        lfWeight: FW_NORMAL.0 as i32,
        lfQuality: ANTIALIASED_QUALITY,
        ..Default::default()
    };
    let face = face.as_wide();
    lf.lfFaceName[..face.len().min(31)].copy_from_slice(&face[..face.len().min(31)]);
    CreateFontIndirectW(&lf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing() -> State {
        State {
            running: true,
            volume: 70,
            loaded: true,
            title: "Artist - Song".into(),
            name: "Classic Vinyl HD".into(),
            ..Default::default()
        }
    }

    #[test]
    fn bars_move_only_while_sound_plays() {
        let still = |s: &State| levels(s, 0) == levels(s, 5);
        assert!(!still(&playing()));
        assert!(still(&State { paused: true, ..playing() }));
        assert!(still(&State { error: "x".into(), ..playing() }));
        assert!(still(&State { loaded: false, ..playing() }), "connecting: no sound yet");
        assert_eq!(levels(&State::default(), 3), levels(&State::default(), 9));
        assert!(levels(&State::default(), 0).iter().all(|&l| l <= 0.5));
        for frame in 0..200 {
            assert!(levels(&playing(), frame).iter().all(|l| (0.25..=1.0).contains(l)));
        }
    }

    #[test]
    fn bars_sit_centred_and_scale_with_dpi() {
        // 96 DPI in a 48 px taskbar: 3 px bars, 2 px gaps, a 14 px box from y 17 to 31.
        let rects = bar_rects(6, 48, 1.0, [1.0, 0.5, 0.0, 0.22]);
        assert_eq!(rects[0], (6, 17, 3, 14));
        assert_eq!(rects[1], (11, 24, 3, 7));
        assert_eq!(rects[2].3, 3, "an empty bar stays visible as a square");
        assert_eq!(icon_width(1.0), 18);
        assert_eq!(icon_width(2.0), 36);
        let mut pixels = vec![0u32; 20 * 48];
        paint_bars(&mut pixels, 20, 48, &rects, 0x123456);
        assert_eq!(pixels[17 * 20 + 6], 0xFF12_3456);
        assert_eq!(pixels[16 * 20 + 6], 0);
    }
    #[test]
    fn tooltip_follows_the_player_like_the_original() {
        assert_eq!(tooltip(&State::default()), "Abrir o Radio Atlas");
        assert_eq!(tooltip(&State { stopped: true, ..playing() }), "Rádio parada");
        assert_eq!(tooltip(&playing()), "Tocando: Artist - Song · 70%");
        assert_eq!(tooltip(&State { paused: true, muted: true, ..playing() }), "Rádio pausada: Artist - Song · mudo");
        assert_eq!(
            tooltip(&State { error: "Stream desconectado".into(), title: "A\nB".into(), ..playing() }),
            "Stream desconectado: A B · 70%"
        );
    }

    #[test]
    fn label_shows_a_short_name_only_while_loaded() {
        assert_eq!(label(&playing()).as_deref(), Some("Classic Vinyl HD"));
        assert_eq!(label(&State { stopped: true, ..playing() }), None);
        assert_eq!(label(&State::default()), None);
        let long = State { name: "Rádio Excelsior da Bahia FM 103,5".into(), ..playing() };
        let shown = label(&long).unwrap();
        assert!(shown.chars().count() <= 20);
        assert!(shown.ends_with('…'));
    }
}
