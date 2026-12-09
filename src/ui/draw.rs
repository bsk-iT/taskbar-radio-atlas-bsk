//! Direct2D/DirectWrite helpers for the window chrome: fonts, text, icons and shapes in DIPs.

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

use super::layout::Rect;

pub fn color(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 255) as f32 / 255.0,
        g: ((rgb >> 8) & 255) as f32 / 255.0,
        b: (rgb & 255) as f32 / 255.0,
        a: alpha,
    }
}

pub fn d2d(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Centre,
    Right,
}

/// Segoe Fluent Icons (Windows 11) or Segoe MDL2 Assets code points.
pub mod glyph {
    pub const SHUFFLE: char = '\u{e8b1}';
    pub const CLOSE: char = '\u{e8bb}';
    pub const ADD: char = '\u{e710}';
    pub const REMOVE: char = '\u{e738}';
    pub const STAR: char = '\u{e734}';
    pub const STAR_FILLED: char = '\u{e735}';
    pub const PREVIOUS: char = '\u{e892}';
    pub const PLAY: char = '\u{e768}';
    pub const PAUSE: char = '\u{e769}';
    pub const NEXT: char = '\u{e893}';
    pub const STOP: char = '\u{e71a}';
    pub const VOLUME: char = '\u{e767}';
    pub const MUTE: char = '\u{e74f}';
    pub const SPEAKERS: char = '\u{e7f5}';
}

pub struct Fonts {
    pub write: IDWriteFactory,
    pub heading: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub body_bold: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    pub caption: IDWriteTextFormat,
    pub caption_bold: IDWriteTextFormat,
    pub icon: IDWriteTextFormat,
    pub icon_small: IDWriteTextFormat,
}

impl Fonts {
    pub fn new() -> Result<Self> {
        unsafe {
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let icons = if has_family(&write, w!("Segoe Fluent Icons")) {
                w!("Segoe Fluent Icons")
            } else {
                w!("Segoe MDL2 Assets")
            };
            let format = |family: PCWSTR, size: f32, weight: DWRITE_FONT_WEIGHT| -> Result<IDWriteTextFormat> {
                let format = write.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("pt-BR"),
                )?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let sign = write.CreateEllipsisTrimmingSign(&format)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                format.SetTrimming(&trimming, &sign)?;
                Ok(format)
            };
            let ui = w!("Segoe UI");
            Ok(Self {
                heading: format(ui, 15.0, DWRITE_FONT_WEIGHT_BOLD)?,
                body: format(ui, 13.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                body_bold: format(ui, 13.0, DWRITE_FONT_WEIGHT_BOLD)?,
                small: format(ui, 12.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                caption: format(ui, 11.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                caption_bold: format(ui, 11.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                icon: format(icons, 15.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                icon_small: format(icons, 13.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                write,
            })
        }
    }

    /// Advance width of `text` in DIPs.
    pub fn measure(&self, text: &str, format: &IDWriteTextFormat) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.write.CreateTextLayout(&wide, format, 10_000.0, 100.0) else { return 0.0 };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_err() {
                return 0.0;
            }
            metrics.widthIncludingTrailingWhitespace.ceil()
        }
    }
}

unsafe fn has_family(write: &IDWriteFactory, name: PCWSTR) -> bool {
    let mut collection = None;
    if write.GetSystemFontCollection(&mut collection, false).is_err() {
        return false;
    }
    let Some(collection) = collection else { return false };
    let (mut index, mut exists) = (0u32, BOOL(0));
    collection.FindFamilyName(name, &mut index, &mut exists).is_ok() && exists.as_bool()
}

/// One frame's drawing context.
pub struct Canvas<'a> {
    pub target: &'a ID2D1RenderTarget,
    pub brush: &'a ID2D1SolidColorBrush,
    pub fonts: &'a Fonts,
}

impl Canvas<'_> {
    fn paint(&self, rgb: u32, alpha: f32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color(rgb, alpha)) };
        self.brush
    }

    pub fn fill(&self, r: Rect, rgb: u32, alpha: f32) {
        unsafe { self.target.FillRectangle(&d2d(r), self.paint(rgb, alpha)) };
    }

    pub fn round(&self, r: Rect, radius: f32, rgb: u32, alpha: f32) {
        let rounded = D2D1_ROUNDED_RECT { rect: d2d(r), radiusX: radius, radiusY: radius };
        unsafe { self.target.FillRoundedRectangle(&rounded, self.paint(rgb, alpha)) };
    }

    /// A 1 px (or `width`) outline drawn inside `r`.
    pub fn outline(&self, r: Rect, radius: f32, rgb: u32, alpha: f32, width: f32) {
        let r = r.inset(width / 2.0, width / 2.0);
        let rounded = D2D1_ROUNDED_RECT { rect: d2d(r), radiusX: radius, radiusY: radius };
        unsafe { self.target.DrawRoundedRectangle(&rounded, self.paint(rgb, alpha), width, None) };
    }

    pub fn circle(&self, x: f32, y: f32, radius: f32, rgb: u32, alpha: f32) {
        let ellipse = D2D1_ELLIPSE { point: D2D_POINT_2F { x, y }, radiusX: radius, radiusY: radius };
        unsafe { self.target.FillEllipse(&ellipse, self.paint(rgb, alpha)) };
    }

    pub fn text(&self, r: Rect, text: &str, format: &IDWriteTextFormat, rgb: u32, alpha: f32, align: Align) {
        if text.is_empty() || r.w <= 0.0 {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let _ = format.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Centre => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            self.target.DrawText(
                &wide,
                format,
                &d2d(r),
                self.paint(rgb, alpha),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn icon(&self, r: Rect, glyph: char, format: &IDWriteTextFormat, rgb: u32, alpha: f32) {
        let mut buffer = [0u8; 4];
        self.text(r, glyph.encode_utf8(&mut buffer), format, rgb, alpha, Align::Centre);
    }

    pub fn push_clip(&self, r: Rect) {
        unsafe { self.target.PushAxisAlignedClip(&d2d(r), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn pop_clip(&self) {
        unsafe { self.target.PopAxisAlignedClip() };
    }
}
