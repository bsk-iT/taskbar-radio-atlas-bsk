//! Direct2D painter for `Globe` (paint order: globe.md §1.3). The host owns the render target,
//! calls BeginDraw/EndDraw and sets the transform so the globe area starts at (0, 0) in DIPs.

use std::mem::ManuallyDrop;

use windows::core::{w, Interface, Result};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN};

use super::globe::{darker, lighter, Figures, Globe, GlobeTheme, PathPoint, Tooltip};

fn color(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 255) as f32 / 255.0,
        g: ((rgb >> 8) & 255) as f32 / 255.0,
        b: (rgb & 255) as f32 / 255.0,
        a: alpha,
    }
}

fn point(x: f64, y: f64) -> D2D_POINT_2F {
    D2D_POINT_2F { x: x as f32, y: y as f32 }
}

fn circle(x: f64, y: f64, r: f64) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE { point: point(x, y), radiusX: r as f32, radiusY: r as f32 }
}

/// Device-dependent objects, recreated when the host's render target changes.
struct Resources {
    target: *mut core::ffi::c_void,
    factory: ID2D1Factory,
    brush: ID2D1SolidColorBrush,
    layer: ID2D1Layer,
    sphere: Option<(u32, ID2D1RadialGradientBrush)>,
    /// Sprite batch for ordinary markers; None falls back to one ellipse each.
    sprites: Option<(ID2D1DeviceContext3, ID2D1SpriteBatch, ID2D1Bitmap)>,
}

pub struct GlobePainter {
    write: IDWriteFactory,
    title: IDWriteTextFormat,
    note: IDWriteTextFormat,
    resources: Option<Resources>,
    countries: Figures,
    active: Figures,
    grid: Figures,
    rects: Vec<D2D_RECT_F>,
    colors: Vec<D2D1_COLOR_F>,
    ellipses: Vec<(D2D1_ELLIPSE, f32)>,
    lines: Vec<D2D_POINT_2F>,
}

impl GlobePainter {
    pub fn new() -> Result<Self> {
        unsafe {
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |size: f32| -> Result<IDWriteTextFormat> {
                let format = write.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("pt-BR"),
                )?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let sign = write.CreateEllipsisTrimmingSign(&format)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                format.SetTrimming(&trimming, &sign)?;
                Ok(format)
            };
            Ok(Self {
                title: format(12.0)?,
                note: format(11.0)?,
                write,
                resources: None,
                countries: Figures::default(),
                active: Figures::default(),
                grid: Figures::default(),
                rects: Vec::new(),
                colors: Vec::new(),
                ellipses: Vec::new(),
                lines: Vec::new(),
            })
        }
    }

    /// Drops device resources; call when the render target is recreated.
    pub fn reset(&mut self) {
        self.resources = None;
    }

    unsafe fn ensure<'a>(slot: &'a mut Option<Resources>, target: &ID2D1RenderTarget) -> Result<&'a mut Resources> {
        if slot.as_ref().is_some_and(|r| r.target != target.as_raw()) {
            *slot = None;
        }
        if slot.is_none() {
            let factory = target.GetFactory()?;
            let brush = target.CreateSolidColorBrush(&color(0, 1.0), None)?;
            let layer = target.CreateLayer(None)?;
            let sprites = match target.cast::<ID2D1DeviceContext3>() {
                Ok(context) => {
                    // Soft 16 px dot, premultiplied white; the sprite colour tints it.
                    let mut pixels = [0u8; 16 * 16 * 4];
                    for y in 0..16 {
                        for x in 0..16 {
                            let distance = ((x as f64 - 7.5).powi(2) + (y as f64 - 7.5).powi(2)).sqrt();
                            let a = ((8.0 - distance).clamp(0.0, 1.0) * 255.0) as u8;
                            pixels[(y * 16 + x) * 4..][..4].copy_from_slice(&[a; 4]);
                        }
                    }
                    let bitmap = target.CreateBitmap(
                        D2D_SIZE_U { width: 16, height: 16 },
                        Some(pixels.as_ptr().cast()),
                        64,
                        &D2D1_BITMAP_PROPERTIES {
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                            dpiX: 96.0,
                            dpiY: 96.0,
                        },
                    )?;
                    let batch = context.CreateSpriteBatch()?;
                    Some((context, batch, bitmap))
                }
                Err(_) => None,
            };
            *slot = Some(Resources { target: target.as_raw(), factory, brush, layer, sphere: None, sprites });
        }
        Ok(slot.as_mut().expect("created above"))
    }

    /// Draws the globe for `globe`'s current camera and size, and lays out its markers for hit
    /// testing.
    pub fn paint(&mut self, target: &ID2D1RenderTarget, globe: &mut Globe, theme: &GlobeTheme) -> Result<()> {
        unsafe {
            globe.layout();
            let view = globe.view();
            let (width, height) = globe.size();
            if width <= 0.0 || height <= 0.0 {
                return Ok(());
            }
            self.countries.clear();
            self.active.clear();
            self.grid.clear();
            for curve in globe.grid() {
                self.grid.add_curve(&view, curve);
            }
            let active = globe.active_country().to_owned();
            for shape in globe.shapes() {
                if !active.is_empty() && shape.code == active {
                    self.active.add_shape(&view, shape);
                } else {
                    self.countries.add_shape(&view, shape);
                }
            }
            let (selected, highlighted) = (globe.selected(), globe.highlighted());
            self.rects.clear();
            self.colors.clear();
            self.ellipses.clear();
            let mut accented = Vec::new();
            for marker in globe.markers().iter().filter(|m| m.visible) {
                let (x, y) = marker.screen;
                if Some(marker.station) == selected {
                    accented.push((x, y, true));
                } else if Some(marker.station) == highlighted {
                    accented.push((x, y, false));
                } else {
                    let r = (1.7 + marker.depth * 1.25) as f32;
                    let alpha = (0.42 + marker.depth * 0.48) as f32;
                    let (x, y) = (x as f32, y as f32);
                    self.rects.push(D2D_RECT_F { left: x - r, top: y - r, right: x + r, bottom: y + r });
                    self.colors.push(color(theme.signal, alpha));
                    self.ellipses.push((D2D1_ELLIPSE { point: D2D_POINT_2F { x, y }, radiusX: r, radiusY: r }, alpha));
                }
            }

            let countries = path(target, &self.countries, true, &mut self.lines)?;
            let active_path = path(target, &self.active, true, &mut self.lines)?;
            let grid = path(target, &self.grid, false, &mut self.lines)?;
            let res = Self::ensure(&mut self.resources, target)?;
            let brush = &res.brush;
            let fill = |rgb: u32, alpha: f32| {
                brush.SetColor(&color(rgb, alpha));
                brush
            };

            target.FillRectangle(
                &D2D_RECT_F { left: 0.0, top: 0.0, right: width as f32, bottom: height as f32 },
                fill(theme.background, 1.0),
            );
            // Qt's two-circle gradient approximated by D2D's offset-origin radial gradient.
            if res.sphere.as_ref().is_none_or(|(key, _)| *key != theme.sphere) {
                let stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: color(lighter(theme.sphere, 1.7), 1.0) },
                    D2D1_GRADIENT_STOP { position: 0.62, color: color(theme.sphere, 1.0) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: color(darker(theme.sphere, 1.8), 1.0) },
                ];
                let collection = target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
                let gradient = target.CreateRadialGradientBrush(
                    &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                        center: point(0.0, 0.0),
                        gradientOriginOffset: point(0.0, 0.0),
                        radiusX: 1.0,
                        radiusY: 1.0,
                    },
                    None,
                    &collection,
                )?;
                res.sphere = Some((theme.sphere, gradient));
            }
            let (_, gradient) = res.sphere.as_ref().expect("created above");
            let r = view.radius;
            gradient.SetCenter(point(view.cx, view.cy));
            gradient.SetGradientOriginOffset(point(-0.28 * r, -0.32 * r));
            gradient.SetRadiusX(r as f32);
            gradient.SetRadiusY(r as f32);
            let sphere = circle(view.cx, view.cy, r);
            target.FillEllipse(&sphere, gradient);

            // Everything fallible happens before PushLayer, so an error can never leave it open.
            if let Some((_, batch, _)) = &res.sprites {
                batch.Clear();
                if !self.rects.is_empty() {
                    batch.AddSprites(
                        self.rects.len() as u32,
                        self.rects.as_ptr(),
                        None,
                        Some(self.colors.as_ptr()),
                        None,
                        size_of::<D2D_RECT_F>() as u32,
                        0,
                        size_of::<D2D1_COLOR_F>() as u32,
                        0,
                    )?;
                }
            }
            // The mask costs a layer; skip it when the sphere covers the whole area.
            let mut layer = None;
            if view.needs_clip() {
                let mask = res.factory.CreateEllipseGeometry(&circle(view.cx, view.cy, (r - 0.5).max(0.0)))?;
                let params = D2D1_LAYER_PARAMETERS {
                    contentBounds: D2D_RECT_F { left: 0.0, top: 0.0, right: width as f32, bottom: height as f32 },
                    geometricMask: ManuallyDrop::new(Some(mask.cast()?)),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: 1.0,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                target.PushLayer(&params, &res.layer);
                layer = Some(params);
            }
            if let Some(grid) = &grid {
                target.DrawGeometry(grid, fill(theme.grid, 0.18), (r / 500.0).clamp(0.7, 1.5) as f32, None);
            }
            if let Some(countries) = &countries {
                target.FillGeometry(countries, fill(theme.land, 0.9), None);
                target.DrawGeometry(countries, fill(theme.outline, 0.34), 0.7, None);
            }
            // Drawn after the rest (the original keeps file order) so its border is never covered.
            if let Some(active) = &active_path {
                target.FillGeometry(active, fill(theme.accent, 0.38), None);
                target.DrawGeometry(active, fill(theme.accent, 0.95), 1.5, None);
            }
            match &res.sprites {
                Some((context, batch, bitmap)) if !self.rects.is_empty() => {
                    // Sprite batches require aliased mode (D2DERR_WRONG_STATE otherwise).
                    target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                    context.DrawSpriteBatch(
                        batch,
                        0,
                        self.rects.len() as u32,
                        bitmap,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        D2D1_SPRITE_OPTIONS_NONE,
                    );
                    target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                }
                Some(_) => {}
                None => {
                    for (ellipse, alpha) in &self.ellipses {
                        target.FillEllipse(ellipse, fill(theme.signal, *alpha));
                    }
                }
            }
            for (x, y, is_selected) in accented {
                target.FillEllipse(&circle(x, y, if is_selected { 4.2 } else { 3.7 }), fill(theme.accent, 1.0));
                let (ring, alpha, stroke) = if is_selected { (8.5, 0.72, 1.2) } else { (7.5, 0.92, 1.4) };
                target.DrawEllipse(&circle(x, y, ring), fill(theme.accent, alpha), stroke, None);
            }
            if let Some(mut params) = layer {
                target.PopLayer();
                ManuallyDrop::drop(&mut params.geometricMask);
            }
            target.DrawEllipse(&sphere, fill(theme.outline, 0.52), 1.1, None);

            if let Some(tooltip) = globe.tooltip() {
                self.tooltip(target, &tooltip, width, height, theme)?;
            }
            Ok(())
        }
    }

    unsafe fn tooltip(
        &mut self,
        target: &ID2D1RenderTarget,
        tip: &Tooltip,
        width: f64,
        height: f64,
        theme: &GlobeTheme,
    ) -> Result<()> {
        let text: Vec<u16> = tip.title.encode_utf16().collect();
        let max = 280f64.min((width - 16.0).max(0.0));
        let box_width = if tip.landing {
            max
        } else {
            let natural = self.write.CreateTextLayout(&text, &self.title, f32::MAX, f32::MAX)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            natural.GetMetrics(&mut metrics)?;
            max.min(metrics.widthIncludingTrailingWhitespace as f64 + 20.0)
        };
        let content = (box_width - 20.0).max(0.0) as f32;
        let title = self.write.CreateTextLayout(&text, &self.title, content, f32::MAX)?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        title.GetMetrics(&mut metrics)?;
        let mut content_height = metrics.height as f64;
        let note = match tip.note {
            Some(note) => {
                let text: Vec<u16> = note.encode_utf16().collect();
                let layout = self.write.CreateTextLayout(&text, &self.note, content, f32::MAX)?;
                let mut m = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut m)?;
                let top = content_height + 2.0;
                content_height = top + m.height as f64;
                Some((layout, top))
            }
            None => None,
        };
        let box_height = content_height + 14.0;
        let x = (width - box_width - 8.0).min((tip.anchor.0 + 14.0).max(8.0));
        let y = (height - box_height - 8.0).min((tip.anchor.1 + 14.0).max(8.0));
        let res = Self::ensure(&mut self.resources, target)?;
        let brush = &res.brush;
        let rect = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x as f32,
                top: y as f32,
                right: (x + box_width) as f32,
                bottom: (y + box_height) as f32,
            },
            radiusX: 2.0,
            radiusY: 2.0,
        };
        brush.SetColor(&color(theme.background, 0.94));
        target.FillRoundedRectangle(&rect, brush);
        brush.SetColor(&color(theme.outline, 0.5));
        target.DrawRoundedRectangle(&rect, brush, 1.0, None);
        brush.SetColor(&color(theme.text, 1.0));
        target.DrawTextLayout(point(x + 10.0, y + 7.0), &title, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        if let Some((layout, top)) = note {
            brush.SetColor(&color(theme.text, 0.66));
            target.DrawTextLayout(point(x + 10.0, y + 7.0 + top), &layout, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        Ok(())
    }
}

/// One path geometry for a group of figures; segment flags follow each edge's `stroked`.
unsafe fn path(
    target: &ID2D1RenderTarget,
    figures: &Figures,
    closed: bool,
    lines: &mut Vec<D2D_POINT_2F>,
) -> Result<Option<ID2D1PathGeometry>> {
    if figures.spans.is_empty() {
        return Ok(None);
    }
    let geometry = target.GetFactory()?.CreatePathGeometry()?;
    let sink = geometry.Open()?;
    sink.SetFillMode(D2D1_FILL_MODE_WINDING);
    for &(start, end) in &figures.spans {
        let points = &figures.points[start..end];
        let begin = if closed { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
        sink.BeginFigure(D2D_POINT_2F { x: points[0].x, y: points[0].y }, begin);
        let mut stroked = true;
        // Runs of equally flagged edges go in one AddLines call; the closing edge is explicit so
        // its flag (stored on the first point) applies.
        let tail = closed.then_some(points[0]);
        let mut edges = points[1..].iter().chain(tail.iter()).peekable();
        while let Some(&first) = edges.next() {
            if first.stroked != stroked {
                stroked = first.stroked;
                sink.SetSegmentFlags(if stroked { D2D1_PATH_SEGMENT_NONE } else { D2D1_PATH_SEGMENT_FORCE_UNSTROKED });
            }
            lines.clear();
            lines.push(D2D_POINT_2F { x: first.x, y: first.y });
            while let Some(next) = edges.next_if(|p: &&PathPoint| p.stroked == stroked) {
                lines.push(D2D_POINT_2F { x: next.x, y: next.y });
            }
            sink.AddLines(lines);
        }
        if !stroked {
            sink.SetSegmentFlags(D2D1_PATH_SEGMENT_NONE);
        }
        sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
    }
    sink.Close()?;
    Ok(Some(geometry))
}

/// Render target properties for a window at `dpi` (DIP coordinates).
pub fn target_properties(dpi: f32) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_UNKNOWN, alphaMode: D2D1_ALPHA_MODE_UNKNOWN },
        dpiX: dpi,
        dpiY: dpi,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    }
}
