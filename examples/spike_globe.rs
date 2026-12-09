use serde_json::Value;
use std::{cell::RefCell, f64::consts::PI, time::Instant};
use windows::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Dxgi::Common::*,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            ProcessStatus::*,
            Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

#[derive(Clone, Copy)]
struct V(f64, f64, f64);
fn world(lat: f64, lon: f64) -> V {
    let (a, b) = lat.to_radians().sin_cos();
    let (c, d) = lon.to_radians().sin_cos();
    V(b * d, b * c, a)
}
fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 255) as f32 / 255.,
        g: ((rgb >> 8) & 255) as f32 / 255.,
        b: (rgb & 255) as f32 / 255.,
        a,
    }
}
fn pt(x: f64, y: f64) -> D2D_POINT_2F {
    D2D_POINT_2F { x: x as f32, y: y as f32 }
}
struct Ring {
    points: Vec<V>,
    min: [f64; 3],
    max: [f64; 3],
}
impl Ring {
    fn bounds(&self, axis: [f64; 3]) -> (f64, f64) {
        let mut low = 0.;
        let mut high = 0.;
        for (i, a) in axis.iter().enumerate() {
            if *a >= 0. {
                low += a * self.min[i];
                high += a * self.max[i];
            } else {
                low += a * self.max[i];
                high += a * self.min[i];
            }
        }
        (low, high)
    }
}
struct Country {
    name: String,
    code: String,
    polygons: Vec<Vec<Vec<(f64, f64)>>>,
    rings: Vec<Ring>,
}
fn load() -> Vec<Country> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fork/omarchy-radio-atlas/assets/countries.json");
    let json: Value = serde_json::from_slice(&std::fs::read(path).expect("countries.json")).expect("country JSON");
    json["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| {
            let g = &f["geometry"];
            let arr = g["coordinates"].as_array()?;
            let polys: Vec<&Value> = match g["type"].as_str()? {
                "Polygon" => vec![&g["coordinates"]],
                "MultiPolygon" => arr.iter().collect(),
                _ => return None,
            };
            let polygons: Vec<Vec<Vec<(f64, f64)>>> = polys
                .iter()
                .map(|p| {
                    p.as_array()
                        .unwrap()
                        .iter()
                        .map(|ring| {
                            ring.as_array()
                                .unwrap()
                                .iter()
                                .map(|v| (v[0].as_f64().unwrap(), v[1].as_f64().unwrap()))
                                .collect()
                        })
                        .collect()
                })
                .collect();
            let rings = polygons
                .iter()
                .filter_map(|p| p.first())
                .map(|r| {
                    let points: Vec<V> = r.iter().map(|&(lon, lat)| world(lat, lon)).collect();
                    let mut min = [f64::INFINITY; 3];
                    let mut max = [f64::NEG_INFINITY; 3];
                    for v in &points {
                        for (i, x) in [v.0, v.1, v.2].iter().enumerate() {
                            min[i] = min[i].min(*x);
                            max[i] = max[i].max(*x);
                        }
                    }
                    Ring { points, min, max }
                })
                .collect();
            Some(Country {
                name: f["properties"]["name"].as_str().unwrap_or("").into(),
                code: f["properties"]["code"].as_str().unwrap_or("").into(),
                polygons,
                rings,
            })
        })
        .collect()
}
fn contains(r: &[(f64, f64)], lon: f64, lat: f64) -> bool {
    if r.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = r.len() - 1;
    for i in 0..r.len() {
        let (x, y) = r[i];
        let (xx, yy) = r[j];
        if (y > lat) != (yy > lat) && lon < (xx - x) * (lat - y) / (yy - y) + x {
            inside = !inside;
        }
        j = i;
    }
    inside
}
struct Camera {
    lat: f64,
    lon: f64,
    scale: f64,
    w: f64,
    h: f64,
}
impl Camera {
    fn radius(&self) -> f64 {
        self.w.min(self.h) * 0.44 * self.scale
    }
    fn projection(&self) -> (f64, f64, f64, f64) {
        let (sl, cl) = self.lat.to_radians().sin_cos();
        let (so, co) = self.lon.to_radians().sin_cos();
        (sl, cl, so, co)
    }
    fn project(v: V, (sl, cl, so, co): (f64, f64, f64, f64)) -> (f64, f64, f64) {
        let h = v.0 * co + v.1 * so;
        (v.1 * co - v.0 * so, cl * v.2 - sl * h, sl * v.2 + cl * h)
    }
    fn screen(&self, x: f64, y: f64) -> D2D_POINT_2F {
        pt(self.w / 2. + x * self.radius(), self.h / 2. - y * self.radius())
    }
    fn rotate(&mut self, dx: f64, dy: f64) {
        self.lon = (self.lon - dx * 0.22 / self.scale + 180.).rem_euclid(360.) - 180.;
        self.lat = (self.lat + dy * 0.18 / self.scale).clamp(-78., 78.);
    }
    fn unproject(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let x = (x - self.w / 2.) / self.radius();
        let y = -(y - self.h / 2.) / self.radius();
        let q = x * x + y * y;
        if q > 1. {
            return None;
        }
        let z = (1. - q).sqrt();
        let (s, c) = self.lat.to_radians().sin_cos();
        let lat = (y * c + z * s).asin().to_degrees();
        let lon = (self.lon + x.atan2(z * c - y * s).to_degrees() + 180.).rem_euclid(360.) - 180.;
        Some((lat, lon))
    }
}
struct App {
    factory: ID2D1Factory,
    target: ID2D1HwndRenderTarget,
    countries: Vec<Country>,
    grid: Vec<Vec<V>>,
    markers: Vec<V>,
    cam: Camera,
    down: bool,
    dragged: bool,
    last: (i32, i32),
    sample: Instant,
    vx: f64,
    vy: f64,
    last_frame: Instant,
    projected: Vec<(f64, f64, f64)>,
    visible: Vec<(D2D1_ELLIPSE, f32)>,
    rects: Vec<D2D_RECT_F>,
    colors: Vec<D2D1_COLOR_F>,
    sprites: Option<(ID2D1DeviceContext3, ID2D1SpriteBatch, ID2D1Bitmap)>,
    ellipses: bool,
}
thread_local! { static APP:RefCell<Option<App>>=const { RefCell::new(None) }; }
fn coords(lp: LPARAM) -> (i32, i32) {
    ((lp.0 as u16 as i16) as i32, ((lp.0 >> 16) as u16 as i16) as i32)
}
unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        let _ = DestroyWindow(hwnd);
        return LRESULT(0);
    }
    APP.with(|a| {
        let Ok(mut b) = a.try_borrow_mut() else { return DefWindowProcW(hwnd, msg, wp, lp) };
        if let Some(app) = b.as_mut() {
            match msg {
                WM_DESTROY => {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                WM_SIZE => {
                    let (w, h) = ((lp.0 & 0xffff) as u32, ((lp.0 >> 16) & 0xffff) as u32);
                    if w > 0 && h > 0 {
                        let _ = app.target.Resize(&D2D_SIZE_U { width: w, height: h });
                        app.cam.w = w as f64;
                        app.cam.h = h as f64;
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let _ = SetCapture(hwnd);
                    app.down = true;
                    app.dragged = false;
                    app.last = coords(lp);
                    app.sample = Instant::now();
                    app.vx = 0.;
                    app.vy = 0.;
                    return LRESULT(0);
                }
                WM_MOUSEMOVE if app.down => {
                    let now = Instant::now();
                    let pos = coords(lp);
                    let dx = (pos.0 - app.last.0) as f64;
                    let dy = (pos.1 - app.last.1) as f64;
                    let dt = now.duration_since(app.sample).as_secs_f64();
                    if dx != 0. || dy != 0. {
                        app.dragged = true;
                        app.cam.rotate(dx, dy);
                        if dt > 0. && dt <= 0.25 {
                            let (vx, vy) = (dx / dt, dy / dt);
                            app.vx = 0.25 * app.vx + 0.75 * vx;
                            app.vy = 0.25 * app.vy + 0.75 * vy;
                        }
                        app.sample = now;
                        app.last = pos;
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONUP if app.down => {
                    let _ = ReleaseCapture();
                    app.down = false;
                    if !app.dragged {
                        let (x, y) = coords(lp);
                        if let Some((lat, lon)) = app.cam.unproject(x as f64, y as f64) {
                            if let Some(c) = app.countries.iter().find(|c| {
                                c.polygons.iter().any(|p| {
                                    !p.is_empty()
                                        && contains(&p[0], lon, lat)
                                        && !p[1..].iter().any(|r| contains(r, lon, lat))
                                })
                            }) {
                                println!("country: {} ({})", c.name, c.code);
                            } else {
                                println!("country: none");
                            }
                        }
                    } else {
                        let speed = app.vx.hypot(app.vy);
                        if app.sample.elapsed().as_secs_f64() > 0.1 || speed < 120. {
                            app.vx = 0.;
                            app.vy = 0.
                        } else if speed > 2400. {
                            app.vx *= 2400. / speed;
                            app.vy *= 2400. / speed;
                        }
                    }
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wp.0 >> 16) as u16 as i16) as f64;
                    app.cam.scale = (app.cam.scale * (delta / 720.).exp()).clamp(0.72, 24.);
                    app.vx = 0.;
                    app.vy = 0.;
                    return LRESULT(0);
                }
                _ => (),
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    })
}
impl App {
    unsafe fn draw(&mut self) -> windows::core::Result<(f64, f64)> {
        let prepare = Instant::now();
        let render: ID2D1RenderTarget = if let Some((ctx, _, _)) = &self.sprites {
            windows::core::Interface::cast(ctx)?
        } else {
            windows::core::Interface::cast(&self.target)?
        };
        let t = &render;
        let cam = &self.cam;
        let r = cam.radius();
        let center = pt(cam.w / 2., cam.h / 2.);
        let ell = D2D1_ELLIPSE { point: center, radiusX: r as f32, radiusY: r as f32 };
        let trig = cam.projection();
        let (sl, cl, so, co) = trig;
        let direction = [cl * co, cl * so, sl];
        let brush = |rgb, a| t.CreateSolidColorBrush(&color(rgb, a), None);
        let land = brush(0x283039, 0.9)?;
        let outline = brush(0x9099a3, 0.34)?;
        let grid = brush(0x7d8791, 0.18)?;
        let marker = brush(0xd9dee3, 0.75)?;
        let stops = [
            D2D1_GRADIENT_STOP { position: 0., color: color(0x1d242c, 1.) },
            D2D1_GRADIENT_STOP { position: 0.62, color: color(0x11151a, 1.) },
            D2D1_GRADIENT_STOP { position: 1., color: color(0x090c0e, 1.) },
        ];
        let collection = t.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
        let grad = t.CreateRadialGradientBrush(
            &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center,
                gradientOriginOffset: pt(-0.28 * r, -0.32 * r),
                radiusX: r as f32,
                radiusY: r as f32,
            },
            None,
            &collection,
        )?;
        let needs_clip = (r - 0.5) < (cam.w / 2.).hypot(cam.h / 2.);
        let mut clipping = if needs_clip {
            let mask = self.factory.CreateEllipseGeometry(&D2D1_ELLIPSE {
                radiusX: (r - 0.5).max(0.) as f32,
                radiusY: (r - 0.5).max(0.) as f32,
                ..ell
            })?;
            let layer = t.CreateLayer(None)?;
            let params = D2D1_LAYER_PARAMETERS {
                contentBounds: D2D_RECT_F { left: 0., top: 0., right: cam.w as f32, bottom: cam.h as f32 },
                geometricMask: std::mem::ManuallyDrop::new(Some(windows::core::Interface::cast(&mask)?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows::Foundation::Numerics::Matrix3x2 {
                    M11: 1.,
                    M12: 0.,
                    M21: 0.,
                    M22: 1.,
                    M31: 0.,
                    M32: 0.,
                },
                opacity: 1.,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            Some((layer, params))
        } else {
            None
        };
        let gridpath = self.factory.CreatePathGeometry()?;
        let gs = gridpath.Open()?;
        for curve in &self.grid {
            let mut drawing = false;
            for &v in curve {
                let (x, y, z) = Camera::project(v, trig);
                if z < 0. {
                    if drawing {
                        gs.EndFigure(D2D1_FIGURE_END_OPEN);
                        drawing = false;
                    }
                    continue;
                }
                let p = cam.screen(x, y);
                if drawing {
                    gs.AddLine(p)
                } else {
                    gs.BeginFigure(p, D2D1_FIGURE_BEGIN_HOLLOW);
                    drawing = true;
                }
            }
            if drawing {
                gs.EndFigure(D2D1_FIGURE_END_OPEN);
            }
        }
        gs.Close()?;
        let countries = self.factory.CreatePathGeometry()?;
        let sink = countries.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        for country in &self.countries {
            for ring in &country.rings {
                if ring.points.len() < 3 {
                    continue;
                }
                let (near, upper) = ring.bounds(direction);
                if upper < 0. {
                    continue;
                }
                if !needs_clip || near >= 0. {
                    let (min_x, max_x) = ring.bounds([-so, co, 0.]);
                    let (min_y, max_y) = ring.bounds([-sl * co, -sl * so, cl]);
                    let half_w = (cam.w / 2. + 1.) / r;
                    let half_h = (cam.h / 2. + 1.) / r;
                    if max_x < -half_w || min_x > half_w || max_y < -half_h || min_y > half_h {
                        continue;
                    }
                }
                self.projected.clear();
                self.projected.extend(ring.points.iter().map(|&v| Camera::project(v, trig)));
                let p = &self.projected;
                if let Some(hidden) = p.iter().position(|v| v.2 < 0.) {
                    let mut prev = p[hidden];
                    let mut start = 0.;
                    let mut drawing = false;
                    for step in 1..=p.len() {
                        let cur = p[(hidden + step) % p.len()];
                        if (prev.2 < 0.) != (cur.2 < 0.) {
                            let ratio = prev.2 / (prev.2 - cur.2);
                            let x = prev.0 + (cur.0 - prev.0) * ratio;
                            let y = prev.1 + (cur.1 - prev.1) * ratio;
                            let len = x.hypot(y);
                            if len > 0. {
                                let (x, y) = (x / len, y / len);
                                let angle = (-y).atan2(x);
                                if cur.2 >= 0. {
                                    sink.BeginFigure(cam.screen(x, y), D2D1_FIGURE_BEGIN_FILLED);
                                    sink.AddLine(cam.screen(cur.0, cur.1));
                                    start = angle;
                                    drawing = true;
                                } else if drawing {
                                    sink.AddLine(cam.screen(x, y));
                                    let sweep = (start - angle).rem_euclid(2. * PI);
                                    let signed = if sweep > PI { sweep - 2. * PI } else { sweep };
                                    let steps = (signed.abs() / 2_f64.to_radians()).ceil() as usize;
                                    sink.SetSegmentFlags(D2D1_PATH_SEGMENT_FORCE_UNSTROKED);
                                    for n in 1..=steps {
                                        let a = angle + signed * n as f64 / steps as f64;
                                        sink.AddLine(cam.screen(a.cos(), -a.sin()));
                                    }
                                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                                    sink.SetSegmentFlags(D2D1_PATH_SEGMENT_NONE);
                                    drawing = false;
                                }
                            }
                        } else if cur.2 >= 0. && drawing {
                            sink.AddLine(cam.screen(cur.0, cur.1));
                        }
                        prev = cur;
                    }
                } else {
                    sink.BeginFigure(cam.screen(p[0].0, p[0].1), D2D1_FIGURE_BEGIN_FILLED);
                    for v in &p[1..] {
                        sink.AddLine(cam.screen(v.0, v.1));
                    }
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }
            }
        }
        sink.Close()?;
        self.visible.clear();
        for &v in &self.markers {
            let (x, y, z) = Camera::project(v, trig);
            if z < 0. {
                continue;
            }
            let p = cam.screen(x, y);
            if p.x < -12. || p.x > cam.w as f32 + 12. || p.y < -12. || p.y > cam.h as f32 + 12. {
                continue;
            }
            let radius = (1.7 + z * 1.25) as f32;
            self.visible.push((D2D1_ELLIPSE { point: p, radiusX: radius, radiusY: radius }, (0.42 + z * 0.48) as f32));
        }
        let points = self.factory.CreatePathGeometry()?;
        if !self.ellipses && self.sprites.is_none() {
            let ps = points.Open()?;
            ps.SetFillMode(D2D1_FILL_MODE_WINDING);
            for (e, _) in &self.visible {
                let x = e.point.x;
                let y = e.point.y;
                let rr = e.radiusX;
                ps.BeginFigure(D2D_POINT_2F { x: x + rr, y }, D2D1_FIGURE_BEGIN_FILLED);
                let arc = |px| D2D1_ARC_SEGMENT {
                    point: D2D_POINT_2F { x: px, y },
                    size: D2D_SIZE_F { width: rr, height: rr },
                    rotationAngle: 0.,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                };
                ps.AddArc(&arc(x - rr));
                ps.AddArc(&arc(x + rr));
                ps.EndFigure(D2D1_FIGURE_END_CLOSED);
            }
            ps.Close()?;
        }
        if let Some((_, batch, _)) = &self.sprites {
            self.rects.clear();
            self.colors.clear();
            for (e, a) in &self.visible {
                let p = e.point;
                let rr = e.radiusX;
                self.rects.push(D2D_RECT_F { left: p.x - rr, top: p.y - rr, right: p.x + rr, bottom: p.y + rr });
                self.colors.push(color(0xd9dee3, *a));
            }
            batch.Clear();
            if !self.rects.is_empty() {
                batch
                    .AddSprites(
                        self.rects.len() as u32,
                        self.rects.as_ptr(),
                        None,
                        Some(self.colors.as_ptr()),
                        None,
                        std::mem::size_of::<D2D_RECT_F>() as u32,
                        0,
                        std::mem::size_of::<D2D1_COLOR_F>() as u32,
                        0,
                    )
                    .map_err(|e| {
                        eprintln!("AddSprites: {e:?}");
                        e
                    })?;
            }
        }
        let cpu = prepare.elapsed().as_secs_f64() * 1000.;
        let start = Instant::now();
        t.BeginDraw();
        t.Clear(Some(&color(0x090a0c, 1.)));
        t.FillEllipse(&ell, &grad);
        if let Some((layer, params)) = &clipping {
            t.PushLayer(params, layer);
        }
        t.DrawGeometry(&gridpath, &grid, (r / 500.).clamp(0.7, 1.5) as f32, None);
        t.FillGeometry(&countries, &land, None);
        t.DrawGeometry(&countries, &outline, 0.7, None);
        if self.ellipses {
            for (e, a) in &self.visible {
                marker.SetOpacity(*a);
                t.FillEllipse(e, &marker);
            }
        } else if let Some((ctx, batch, bitmap)) = &self.sprites {
            if !self.visible.is_empty() {
                t.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                ctx.DrawSpriteBatch(
                    batch,
                    0,
                    self.visible.len() as u32,
                    bitmap,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    D2D1_SPRITE_OPTIONS_NONE,
                );
                t.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
        } else {
            t.FillGeometry(&points, &marker, None);
        }
        if clipping.is_some() {
            t.PopLayer();
        }
        outline.SetOpacity(0.52);
        t.DrawEllipse(&ell, &outline, 1.1, None);
        let result = t.EndDraw(None, None);
        let elapsed = start.elapsed().as_secs_f64() * 1000.;
        if let Some((_, params)) = &mut clipping {
            std::mem::ManuallyDrop::drop(&mut params.geometricMask);
        }
        result.map_err(|e| {
            eprintln!("EndDraw: {e:?}");
            e
        })?;
        Ok((cpu, elapsed))
    }
    fn advance(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f64();
        self.last_frame = now;
        if self.down {
            return;
        }
        let speed = self.vx.hypot(self.vy);
        if dt > 0.1 {
            self.vx = 0.;
            self.vy = 0.;
            return;
        }
        if speed > 1e-9 {
            let time = dt.min(speed / 1800.);
            let next = (speed - 1800. * time).max(0.);
            let distance = (speed + next) * time / 2.;
            let (x, y) = (self.vx / speed, self.vy / speed);
            self.cam.rotate(x * distance, y * distance);
            self.vx = x * next;
            self.vy = y * next;
            if (self.cam.lat >= 78. && self.vy > 0.) || (self.cam.lat <= -78. && self.vy < 0.) {
                self.vy = 0.;
            }
        }
    }
}
fn main() -> windows::core::Result<()> {
    unsafe {
        let bench = std::env::args().any(|a| a == "--bench");
        let ellipses = std::env::args().any(|a| a == "--ellipses");
        let path = std::env::args().any(|a| a == "--path");
        let software = std::env::args().any(|a| a == "--software");
        let hardware = std::env::args().any(|a| a == "--hardware");
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None)?;
        let class = w!("RadioAtlasSpikeGlobe");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd),
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let mut rect = RECT { left: 0, top: 0, right: 1180, bottom: 760 };
        AdjustWindowRectEx(&mut rect, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0))?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Radio Atlas globe spike"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            instance,
            None,
        )?;
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let target = factory.CreateHwndRenderTarget(
            &D2D1_RENDER_TARGET_PROPERTIES {
                r#type: if software {
                    D2D1_RENDER_TARGET_TYPE_SOFTWARE
                } else if hardware {
                    D2D1_RENDER_TARGET_TYPE_HARDWARE
                } else {
                    D2D1_RENDER_TARGET_TYPE_DEFAULT
                },
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_UNKNOWN, alphaMode: D2D1_ALPHA_MODE_UNKNOWN },
                dpiX: 96.,
                dpiY: 96.,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            },
            &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width: 1180, height: 760 },
                presentOptions: if bench { D2D1_PRESENT_OPTIONS_IMMEDIATELY } else { D2D1_PRESENT_OPTIONS_NONE },
            },
        )?;
        let sprites = {
            let ctx = windows::core::Interface::cast::<ID2D1DeviceContext3>(&target);
            println!("ID2D1DeviceContext3 QI: {}", ctx.is_ok());
            if !path && !ellipses {
                if let Ok(ctx) = ctx {
                    let batch = ctx.CreateSpriteBatch()?;
                    let mut pixels = [0u8; 16 * 16 * 4];
                    for y in 0..16 {
                        for x in 0..16 {
                            let dist = ((x as f64 - 7.5).powi(2) + (y as f64 - 7.5).powi(2)).sqrt();
                            let a = ((8. - dist).clamp(0., 1.) * 255.) as u8;
                            let i = (y * 16 + x) * 4;
                            pixels[i..i + 4].copy_from_slice(&[a, a, a, a]);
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
                            dpiX: 96.,
                            dpiY: 96.,
                        },
                    )?;
                    Some((ctx, batch, bitmap))
                } else {
                    None
                }
            } else {
                None
            }
        };
        println!(
            "markers: {}",
            if ellipses {
                "ellipses"
            } else if sprites.is_some() {
                "sprite batch"
            } else {
                "path"
            }
        );
        let mut grid = Vec::new();
        for lat in (-60..=60).step_by(30) {
            grid.push((-180..=180).step_by(3).map(|lon| world(lat as f64, lon as f64)).collect());
        }
        for lon in (-150..=180).step_by(30) {
            grid.push((-90..=90).step_by(3).map(|lat| world(lat as f64, lon as f64)).collect());
        }
        let markers = (0..5000)
            .map(|i| world(((i * 37) % 17000) as f64 / 100. - 85., ((i * 67) % 36000) as f64 / 100. - 180.))
            .collect();
        APP.with(|a| {
            *a.borrow_mut() = Some(App {
                factory,
                target,
                countries: load(),
                grid,
                markers,
                cam: Camera { lat: 18., lon: -20., scale: 1., w: 1180., h: 760. },
                down: false,
                dragged: false,
                last: (0, 0),
                sample: Instant::now(),
                vx: 0.,
                vy: 0.,
                last_frame: Instant::now(),
                projected: Vec::with_capacity(12000),
                visible: Vec::with_capacity(5000),
                rects: Vec::with_capacity(5000),
                colors: Vec::with_capacity(5000),
                sprites,
                ellipses,
            })
        });
        let mut samples: Vec<(f64, f64)> = Vec::with_capacity(600);
        let mut scenario = 0;
        let mut msg = MSG::default();
        let mut done = false;
        while !done {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    done = true;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if done {
                break;
            }
            APP.with(|a| -> windows::core::Result<()> {
                let mut a = a.borrow_mut();
                let app = a.as_mut().unwrap();
                if bench {
                    if samples.is_empty() {
                        app.cam.scale = [1., 3., 12.][scenario];
                        app.cam.lat = if scenario == 0 { 18. } else { 40. };
                        app.cam.lon = if scenario == 0 { -20. } else { 10. };
                    }
                    app.cam.lon += 0.5;
                } else {
                    app.advance();
                }
                let elapsed = app.draw()?;
                if bench {
                    samples.push(elapsed);
                    if samples.len() == 600 {
                        let cpu = samples.iter().map(|v| v.0).sum::<f64>() / 600.;
                        let draw = samples.iter().map(|v| v.1).sum::<f64>() / 600.;
                        samples.sort_by(|a, b| a.1.total_cmp(&b.1));
                        println!(
                            "scale {}: cpu mean {:.3} ms; draw mean {:.3} ms p95 {:.3} ms",
                            app.cam.scale, cpu, draw, samples[569].1
                        );
                        samples.clear();
                        scenario += 1;
                        if scenario == 3 {
                            done = true;
                        }
                    }
                }
                Ok(())
            })?;
        }
        let memory = || -> windows::core::Result<(usize, usize)> {
            let mut pm = PROCESS_MEMORY_COUNTERS_EX {
                cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
                ..Default::default()
            };
            GetProcessMemoryInfo(GetCurrentProcess(), (&mut pm as *mut PROCESS_MEMORY_COUNTERS_EX).cast(), pm.cb)?;
            Ok((pm.WorkingSetSize, pm.PrivateUsage))
        };
        let (ws, private) = memory()?;
        println!("before release: working_set={ws} private={private}");
        APP.with(|a| drop(a.borrow_mut().take()));
        let _ = DestroyWindow(hwnd);
        let (ws, private) = memory()?;
        println!("after release: working_set={ws} private={private}");
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX)?;
        let (ws, private) = memory()?;
        println!("after trim: working_set={ws} private={private}");
        std::process::exit(0)
    }
}
