//! `--globe`: the globe alone in a window until the full window lands (F4). Click a station to
//! play it and a country to highlight it; wheel or +/- zoom; T toggles the light theme; Esc quits.
//! `--globe --bench` measures paint time at the spike's three cameras with 5000 markers.

use std::cell::RefCell;
use std::time::Instant;

use taskbar_radio_atlas_bsk::{
    api::Client,
    geo,
    model::Station,
    player::Player,
    state::StateStore,
    ui::{
        globe::{Camera, Cursor, Event, Globe, GlobeTheme},
        globe_paint::{target_properties, GlobePainter},
    },
};
use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_STATUS: u32 = WM_APP + 1;
// winuser.h; the windows crate keeps it behind the Controls feature.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// The original's default accent; F4 takes the Windows accent colour.
const ACCENT: u32 = 0xff8a3d;

struct App {
    hwnd: HWND,
    factory: ID2D1Factory,
    target: Option<ID2D1HwndRenderTarget>,
    painter: GlobePainter,
    globe: Globe,
    light: bool,
    player: Option<Player>,
    dpi: f32,
    tracking: bool,
    immediate: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

pub fn run(flags: &[&str], client: &Client) -> std::result::Result<(), String> {
    let bench = flags.contains(&"--bench");
    let stations = if bench {
        // The spike's synthetic grid (globe.md §4), so timings compare with docs/spikes/globe.md.
        (0..5000)
            .map(|i| Station {
                uuid: format!("s{i}"),
                latitude: Some(((i * 37) % 17000) as f64 / 100.0 - 85.0),
                longitude: Some(((i * 67) % 36000) as f64 / 100.0 - 180.0),
                ..Default::default()
            })
            .collect()
    } else {
        let world = client.world()?;
        geo::merge_geo_stations(&world, &[], geo::countries())
    };
    unsafe { open(stations, bench, flags.contains(&"--light")).map_err(|e| e.to_string()) }
}

unsafe fn open(stations: Vec<Station>, bench: bool, light: bool) -> Result<()> {
    let instance = GetModuleHandleW(None)?;
    let class = w!("TaskbarRadioAtlasBskGlobe");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    });
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        class,
        w!("Radio Atlas — globo"),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        1180,
        760,
        None,
        None,
        instance,
        None,
    )?;
    // Size the client area to 1180×760 DIPs on the window's monitor.
    let dpi = GetDpiForWindow(hwnd) as f32;
    let mut rect = RECT { left: 0, top: 0, right: (1180.0 * dpi / 96.0) as i32, bottom: (760.0 * dpi / 96.0) as i32 };
    let _ = AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE::default(), dpi as u32);
    let _ = SetWindowPos(hwnd, None, 0, 0, rect.right - rect.left, rect.bottom - rect.top, SWP_NOMOVE | SWP_NOZORDER);

    let mut globe = Globe::new(geo::countries());
    globe.set_drag_threshold(GetSystemMetrics(SM_CXDRAG) as f64 * 96.0 / dpi as f64);
    globe.set_stations(stations);
    let player = (!bench).then(|| {
        let (volume, output) =
            StateStore::new().and_then(|s| s.load()).map(|s| (s.volume, s.output)).unwrap_or((70, String::new()));
        let raw = hwnd.0 as isize;
        Player::new(volume, &output, move || {
            let _ = PostMessageW(HWND(raw as _), WM_STATUS, WPARAM(0), LPARAM(0));
        })
    });
    let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
    APP.with(|app| {
        *app.borrow_mut() = Some(App {
            hwnd,
            factory,
            target: None,
            painter: GlobePainter::new()?,
            globe,
            light,
            player,
            dpi,
            tracking: false,
            immediate: bench,
        });
        Ok::<(), windows::core::Error>(())
    })?;
    resize(hwnd);
    let _ = ShowWindow(hwnd, SW_SHOW);
    if bench {
        let result = run_bench();
        let _ = DestroyWindow(hwnd);
        APP.with(|app| app.borrow_mut().take());
        return result;
    }
    eprintln!("globo: arraste, roda/+/- zoom, clique numa estação toca, T tema, Esc sai");
    let mut message = MSG::default();
    while GetMessageW(&mut message, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    if let Some(app) = APP.with(|app| app.borrow_mut().take()) {
        if let Some(player) = &app.player {
            player.quit();
        }
    }
    Ok(())
}

unsafe fn run_bench() -> Result<()> {
    for (scale, latitude, longitude) in [(1.0, 18.0, -20.0), (3.0, 40.0, 10.0), (12.0, 40.0, 10.0)] {
        let mut times = Vec::with_capacity(600);
        for frame in 0..660 {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let elapsed = with_app(|app| {
                app.globe.camera = Camera { latitude, longitude: longitude + frame as f64 * 0.5, scale };
                let start = Instant::now();
                render(app)?;
                Ok(start.elapsed().as_secs_f64() * 1000.0)
            })?;
            // 60 warm-up frames, like the original's benchmark.
            if frame >= 60 {
                times.push(elapsed);
            }
        }
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        times.sort_by(f64::total_cmp);
        println!("scale {scale}: paint mean {mean:.3} ms, p95 {:.3} ms", times[times.len() * 95 / 100]);
    }
    Ok(())
}

fn with_app<T>(f: impl FnOnce(&mut App) -> Result<T>) -> Result<T> {
    APP.with(|app| f(app.borrow_mut().as_mut().expect("app")))
}

/// Layout, geometry and drawing for one frame, BeginDraw to EndDraw.
unsafe fn render(app: &mut App) -> Result<()> {
    if app.target.is_none() {
        let mut rect = RECT::default();
        GetClientRect(app.hwnd, &mut rect)?;
        let target = app.factory.CreateHwndRenderTarget(
            &target_properties(app.dpi),
            &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: app.hwnd,
                pixelSize: D2D_SIZE_U { width: rect.right as u32, height: rect.bottom as u32 },
                presentOptions: if app.immediate {
                    D2D1_PRESENT_OPTIONS_IMMEDIATELY
                } else {
                    D2D1_PRESENT_OPTIONS_NONE
                },
            },
        )?;
        app.target = Some(target);
    }
    let target: ID2D1RenderTarget = app.target.as_ref().expect("created above").cast()?;
    let theme = if app.light { GlobeTheme::light(ACCENT) } else { GlobeTheme::dark(ACCENT) };
    target.BeginDraw();
    let painted = app.painter.paint(&target, &mut app.globe, &theme);
    let ended = target.EndDraw(None, None);
    if ended.as_ref().is_err_and(|e| e.code() == D2DERR_RECREATE_TARGET) {
        app.target = None;
        app.painter.reset();
        // The caller validates this paint; ask for another one on the new target.
        let _ = InvalidateRect(app.hwnd, None, false);
        return Ok(());
    }
    painted.and(ended)
}

unsafe fn resize(hwnd: HWND) {
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    // WM_SIZE also arrives while the window is created, before the app exists.
    APP.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else { return };
        let Some(app) = borrow.as_mut() else { return };
        if rect.right == 0 || rect.bottom == 0 {
            // Minimized: the globe is no longer visible.
            app.globe.hidden();
            return;
        }
        if let Some(target) = &app.target {
            let _ = target.Resize(&D2D_SIZE_U { width: rect.right as u32, height: rect.bottom as u32 });
        }
        let scale = 96.0 / app.dpi as f64;
        app.globe.set_size(rect.right as f64 * scale, rect.bottom as f64 * scale);
    });
    let _ = InvalidateRect(hwnd, None, false);
}

fn mouse(app: &App, lparam: LPARAM) -> (f64, f64) {
    let scale = 96.0 / app.dpi as f64;
    ((lparam.0 as u16 as i16) as f64 * scale, ((lparam.0 >> 16) as u16 as i16) as f64 * scale)
}

fn handle(app: &mut App, events: Vec<Event>) {
    for event in events {
        match event {
            Event::StationActivated(station) => {
                println!("tocando: {}", station.name);
                app.globe.set_selected(&station.uuid);
                if let (Some(player), Some(index)) =
                    (&app.player, app.globe.stations().iter().position(|s| s.uuid == station.uuid))
                {
                    player.play(app.globe.stations().to_vec(), index);
                }
            }
            Event::CountryActivated { code, name } => {
                println!("país: {name} ({code})");
                app.globe.set_active_country(&code);
            }
            Event::InteractionStarted | Event::PointerMoved => {}
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let handled = APP.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else { return None };
        let app = borrow.as_mut()?;
        let now = Instant::now();
        let mut repaint = true;
        match message {
            WM_PAINT => {
                // Validate first: render() may invalidate again (lost device) and that must stick.
                let _ = ValidateRect(hwnd, None);
                let animating = app.globe.tick(now);
                if let Err(e) = render(app) {
                    eprintln!("paint: {e}");
                }
                // Present waits for vsync, so a self-invalidating paint runs at the display rate.
                repaint = animating || app.globe.animating();
            }
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                let (x, y) = mouse(app, lparam);
                let events = app.globe.pointer_down(x, y);
                handle(app, events);
            }
            WM_MOUSEMOVE => {
                if !app.tracking {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    app.tracking = TrackMouseEvent(&mut track).is_ok();
                }
                let (x, y) = mouse(app, lparam);
                let events = app.globe.pointer_move(x, y, now);
                handle(app, events);
            }
            WM_LBUTTONUP => {
                let (x, y) = mouse(app, lparam);
                let events = app.globe.pointer_up(x, y, now);
                // Releasing capture sends WM_CAPTURECHANGED; the gesture is already over by then.
                let _ = ReleaseCapture();
                handle(app, events);
            }
            WM_CAPTURECHANGED => app.globe.pointer_cancel(),
            WM_MOUSELEAVE => {
                app.tracking = false;
                app.globe.pointer_leave();
            }
            WM_MOUSEWHEEL => {
                let events = app.globe.wheel(((wparam.0 >> 16) as u16 as i16) as f64);
                handle(app, events);
            }
            WM_CHAR => match char::from_u32(wparam.0 as u32) {
                Some('+' | '=') => {
                    let events = app.globe.zoom_in(now);
                    handle(app, events);
                }
                Some('-') => {
                    let events = app.globe.zoom_out(now);
                    handle(app, events);
                }
                Some('t' | 'T') => app.light = !app.light,
                _ => repaint = false,
            },
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                repaint = false;
            }
            WM_SETCURSOR if (lparam.0 & 0xffff) as u32 == HTCLIENT => {
                let id = match app.globe.cursor() {
                    Cursor::Open => IDC_ARROW,
                    Cursor::Pointing => IDC_HAND,
                    Cursor::Closed => IDC_SIZEALL,
                };
                if let Ok(cursor) = LoadCursorW(None, id) {
                    SetCursor(cursor);
                }
                return Some(LRESULT(1));
            }
            WM_STATUS => {
                if let Some(player) = &app.player {
                    let status = player.status();
                    let uuid = status.station.as_ref().filter(|_| status.running).map_or("", |s| s.uuid.as_str());
                    app.globe.set_selected(uuid);
                    let state = if !status.error.is_empty() {
                        status.error.clone()
                    } else if status.loaded {
                        "tocando".into()
                    } else {
                        "conectando".into()
                    };
                    println!("[{state}] {} {}", status.station.as_ref().map_or("", |s| s.name.as_str()), status.title);
                }
            }
            WM_DPICHANGED => {
                app.dpi = (wparam.0 & 0xffff) as f32;
                if let Some(target) = &app.target {
                    target.SetDpi(app.dpi, app.dpi);
                }
                // The resize below sends WM_SIZE, which needs the app: finish outside this borrow.
                return None;
            }
            _ => return None,
        }
        if repaint {
            let _ = InvalidateRect(hwnd, None, false);
        }
        Some(LRESULT(0))
    });
    if let Some(result) = handled {
        return result;
    }
    match message {
        WM_SIZE => {
            resize(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
