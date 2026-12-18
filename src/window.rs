//! The Radio Atlas panel: a flyout above the taskbar widget (like taskbar-system-bsk's) with
//! search, the compact globe, tabs, the station list and the player, drawn with Direct2D
//! (docs/spec/ui.md §3–§4). It closes when it loses activation or on Escape. The search box is
//! a native EDIT child (IME, paste and selection come with it). Catalog requests and logos run
//! on worker threads.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use taskbar_radio_atlas_bsk::{
    api::Client,
    favicon::{self, Logo},
    model::{self, Station},
    player::{self, Output, Player, Status},
    scrobble::{self, Listen},
    smtc::{Button, MediaControls},
    state::StateStore,
    ui::{
        atlas::{browse_station, Atlas, Effect, Mode, Request},
        draw::{color, d2d, glyph, Align, Canvas, Fonts},
        globe::{Camera, Cursor, Event, Globe},
        globe_paint::{target_properties, GlobePainter},
        layout::{self, Layout, Rect},
        theme::{self, mix, Theme},
    },
};
use windows::core::{w, Interface, Result, HSTRING, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Controls::{EM_LIMITTEXT, EM_SETCUEBANNER, EM_SETSEL, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ShellExecuteW, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETTASKBARPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_STATUS: u32 = WM_APP + 1;
const WM_DONE: u32 = WM_APP + 2;

const TIMER_SEARCH: usize = 1;
const TIMER_EXPAND: usize = 2;
const TIMER_VOLUME: usize = 3;
const TIMER_TOOLTIP: usize = 4;
const TIMER_COPIED: usize = 5;
const TIMER_COUNTRY: usize = 6;

const TOOLTIP_DELAY: u32 = 500;
/// Deactivations right after opening are the taskbar taking focus back from the click, not
/// the user leaving (taskbar-system-bsk's panel does the same).
const OPEN_GRACE: Duration = Duration::from_millis(600);
/// A click on the widget right after a deactivation closed the panel must not reopen it.
const REOPEN_GUARD: Duration = Duration::from_millis(300);
const TIMER_FOREGROUND: usize = 7;
const LOGO_PIXELS: u32 = (layout::LOGO * 2.0) as u32;

/// Results from worker threads.
static YT_CLIENT: std::sync::LazyLock<taskbar_radio_atlas_bsk::yt::Client> =
    std::sync::LazyLock::new(taskbar_radio_atlas_bsk::yt::Client::new);

fn yt_client() -> &'static taskbar_radio_atlas_bsk::yt::Client {
    &YT_CLIENT
}

/// Resume key for a playable slot URL (`pod:<url>` / `file:<path>`), None for live radio.
fn progress_key(slot_url: &str) -> Option<String> {
    if let Some(url) = slot_url.strip_prefix("pod:") {
        Some(url.to_owned())
    } else if let Some(path) = slot_url.strip_prefix("file:") {
        Some(path.to_owned())
    } else {
        slot_url.strip_prefix("subsonic:").map(str::to_owned)
    }
}

fn subsonic_client() -> std::result::Result<taskbar_radio_atlas_bsk::subsonic::Client, String> {
    let store = StateStore::new().map_err(|e| e.to_string())?;
    let state = store.load().map_err(|e| e.to_string())?;
    let config = state.subsonic.ok_or_else(|| "Subsonic não configurado — use --subsonic add".to_string())?;
    let secret = taskbar_radio_atlas_bsk::subsonic::b64_decode(&state.subsonic_secret)
        .ok_or_else(|| "segredo Subsonic inválido".to_string())?;
    taskbar_radio_atlas_bsk::subsonic::Client::new(config, &secret)
}

fn epoch_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

enum Done {
    Fetch(Request, std::result::Result<Vec<Station>, String>),
    Expand(std::result::Result<Vec<Station>, String>),
    Logo(String, std::result::Result<Logo, String>),
    Outputs(std::result::Result<Vec<Output>, String>),
    TrackSearch(Request, std::result::Result<taskbar_radio_atlas_bsk::yt::SearchPage, String>),
    PodcastShows(std::result::Result<Vec<taskbar_radio_atlas_bsk::yt::PodcastShowRef>, String>),
    PodcastShow(std::result::Result<Vec<taskbar_radio_atlas_bsk::yt::Track>, String>),
    Lyrics(String, Option<taskbar_radio_atlas_bsk::lyrics::LyricsHit>),
    PodcastFeed(std::result::Result<Vec<taskbar_radio_atlas_bsk::podcasts::Episode>, String>),
    LocalFiles(std::result::Result<Vec<Station>, String>),
    SubsonicSearch(Request, std::result::Result<Vec<taskbar_radio_atlas_bsk::subsonic::Song>, String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    None,
    Search,
    Random,
    Globe,
    Tab(usize),
    ModePrev,
    ModeNext,
    Row(usize),
    RowFavorite(usize),
    Scrollbar,
    Track,
    PlayingFavorite,
    Previous,
    PlayPause,
    Next,
    Stop,
    Mute,
    Slider,
    Seek,
    Output,
    OutputRow(usize),
    Menu,
}

/// Panel UI mode (F13 shape): radio stations, music tracks, videos, podcasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiMode {
    Radio = 0,
    Music = 1,
    Video = 2,
    Podcast = 3,
}

impl UiMode {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Music,
            2 => Self::Video,
            3 => Self::Podcast,
            _ => Self::Radio,
        }
    }
    fn word(self) -> &'static str {
        match self {
            Self::Radio => "BSK < RADIO >",
            Self::Music => "BSK < MUSIC >",
            Self::Video => "BSK < VIDEO >",
            Self::Podcast => "BSK < PODCAST >",
        }
    }
    fn prev(self) -> Self {
        match self {
            Self::Radio => Self::Podcast,
            Self::Music => Self::Radio,
            Self::Video => Self::Music,
            Self::Podcast => Self::Video,
        }
    }
    fn next(self) -> Self {
        match self {
            Self::Radio => Self::Music,
            Self::Music => Self::Video,
            Self::Video => Self::Podcast,
            Self::Podcast => Self::Radio,
        }
    }
}

/// One tab of the current UI mode, mapped to its atlas activation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TabAct {
    World,
    Trending,
    Tags,
    Languages,
    Favorites,
    Recent,
    TrackSearch,
    VideoSearch,
    Lyrics,
    TrackFavorites,
    TrackRecent,
    VideoFavorites,
    VideoRecent,
    Podcasts,
    Episodes,
    PodcastSearch,
    PodRecent,
}

/// Keyboard focus order for Tab (Qt's focus chain in the original). `None` in `App::focus`
/// is the list's key catcher.
const FOCUS_ORDER: [Hit; 14] = [
    Hit::Search,
    Hit::Random,
    Hit::Tab(0),
    Hit::Tab(1),
    Hit::Tab(2),
    Hit::None,
    Hit::PlayingFavorite,
    Hit::Previous,
    Hit::PlayPause,
    Hit::Next,
    Hit::Stop,
    Hit::Mute,
    Hit::Slider,
    Hit::Output,
];

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Globe,
    Slider,
    Scroll {
        grab: f32,
    },
    /// A pressed control; the click lands on release over the same control.
    Press(Hit),
}

/// Calls that send messages back to this window; they run after the app borrow is released.
enum Deferred {
    EditText(String),
    Focus(HWND),
    Place(HWND, RECT),
    /// Show (moved to the rect, when given) and bring to the front.
    Show(Option<RECT>),
    Hide,
    Destroy,
}

struct LastTrack {
    key: String,
    artist: String,
    title: String,
    since: Instant,
    epoch: u64,
}

struct App {
    hwnd: HWND,
    edit: HWND,
    edit_font: HFONT,
    /// DPI of `edit_font` and the last EDIT placement, so relayouts touch the EDIT only on change.
    edit_dpi: f32,
    edit_rect: RECT,
    edit_brush: HBRUSH,
    factory: ID2D1Factory,
    target: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    logo_bitmap: Option<ID2D1Bitmap>,
    video_bitmap: Option<ID2D1Bitmap>,
    video_frame_key: usize,
    painter: GlobePainter,
    fonts: Rc<Fonts>,
    globe: Globe,
    atlas: Atlas,
    layout: Layout,
    theme: Theme,
    dpi: f32,
    client: Client,
    store: Option<StateStore>,
    allow_fake_ip: bool,
    player: Player,
    controls: Option<MediaControls>,
    status: Status,
    recorded: String,
    clicked: String,
    player_error: String,
    err_expanded: bool,
    ui_mode: UiMode,
    logo_rows: Vec<String>,
    arrow_cols: (usize, usize, usize),
    volume: u8,
    volume_pending: bool,
    outputs: Vec<Output>,
    outputs_loaded: bool,
    outputs_error: String,
    menu_open: bool,
    menu_scroll: f32,
    /// When the panel last opened, for the activation grace.
    opened_at: Instant,
    /// Last close by deactivation; None until the first.
    closed_at: Option<Instant>,
    scroll: f32,
    hover: Hit,
    focus: Option<Hit>,
    focus_visible: bool,
    mouse: (f32, f32),
    tracking: bool,
    drag: Drag,
    /// Station uuid or output id under a pressed row, so a list that changed before release
    /// cannot turn the click into another row's action.
    press_key: Option<String>,
    tooltip: bool,
    copied: bool,
    logo: Option<(String, Logo)>,
    logo_requested: String,
    last_track: Option<LastTrack>,
    lyrics_requested: Option<String>,
    last_podcast: Option<(String, u64)>,
    country_stamp: Option<SystemTime>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    deferred: Vec<Deferred>,
    immediate: bool,
    /// The window is open (RadioAtlas.qml `opened`); the catalog only grows while it is.
    opened: bool,
    /// A background catalog page is being fetched.
    expanding: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// The EDIT's own window procedure, readable while the app is borrowed.
    static EDIT_PROC: Cell<isize> = const { Cell::new(0) };
}

/// Runs the app: the panel (hidden until opened) and the taskbar widget. `open` shows the
/// panel at once; `--bench` measures the panel alone.
pub fn run(client: Client, bench: bool, open: bool) -> std::result::Result<(), String> {
    unsafe { start(client, bench, open).map_err(|e| e.to_string()) }
}

/// The panel rect next to the widget (or tray icon), away from the taskbar, sized for that
/// monitor's DPI and the work area left free by the taskbar.
unsafe fn panel_rect() -> RECT {
    let anchor = crate::widget::anchor();
    let monitor = MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(monitor, &mut info);
    let (mut dpi_x, mut dpi_y) = (96, 96);
    let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
    let scale = dpi_x as f32 / 96.0;
    let anchor = (anchor.left, anchor.top, anchor.right, anchor.bottom);
    let (free, edge) = free_area(anchor, info.rcWork, info.rcMonitor);
    let (w, h) = layout::panel_size((free.2 - free.0) as f32 / scale, (free.3 - free.1) as f32 / scale);
    let (pw, ph) = ((w * scale).round() as i32, (h * scale).round() as i32);
    // Same integer formula as the tray menu, so both keep the same gap from the taskbar.
    let gap = layout::PANEL_GAP as i32 * dpi_x as i32 / 96;
    let (x, y, ph) = layout::panel_position(anchor, (pw, ph), free, edge, gap);
    RECT { left: x, top: y, right: x + pw, bottom: y + ph }
}

/// Work area minus this monitor's taskbar, and the taskbar's edge. Falls back to the whole work
/// area and the anchor's half when the system does not report the bar on this monitor.
unsafe fn free_area(anchor: layout::Bounds, work: RECT, monitor: RECT) -> (layout::Bounds, layout::Edge) {
    let work = (work.left, work.top, work.right, work.bottom);
    let mut bar = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    let reported = SHAppBarMessage(ABM_GETTASKBARPOS, &mut bar) != 0;
    let rc = bar.rc;
    let on_monitor = reported
        && rc.left < monitor.right
        && rc.right > monitor.left
        && rc.top < monitor.bottom
        && rc.bottom > monitor.top;
    if !on_monitor {
        return (work, layout::guess_edge(anchor, work));
    }
    let edge = match bar.uEdge {
        ABE_TOP => layout::Edge::Top,
        ABE_LEFT => layout::Edge::Left,
        ABE_RIGHT => layout::Edge::Right,
        _ => layout::Edge::Bottom,
    };
    (layout::free_area(work, (rc.left, rc.top, rc.right, rc.bottom), edge), edge)
}

/// The window taking activation is the taskbar (or unknown): the opening click itself, not a
/// click on another app.
unsafe fn to_taskbar(other: HWND) -> bool {
    if other.is_invalid() {
        return true;
    }
    let root = GetAncestor(other, GA_ROOT);
    let mut class = [0u16; 32];
    let len = GetClassNameW(root, &mut class) as usize;
    String::from_utf16_lossy(&class[..len]) == "Shell_TrayWnd"
}

unsafe fn start(client: Client, bench: bool, open: bool) -> Result<()> {
    // The media controls need a UI thread in a single-threaded apartment.
    CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    let instance = GetModuleHandleW(None)?;
    let class = w!("TaskbarRadioAtlasBskWindow");
    RegisterClassW(&WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hIcon: LoadIconW(instance, PCWSTR(1 as _)).unwrap_or_default(),
        ..Default::default()
    });

    let RECT { left: x, top: y, right, bottom } = panel_rect();
    let (pw, ph) = (right - x, bottom - y);
    // A tool window: no taskbar button, no Alt+Tab entry, above the taskbar like a flyout.
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class,
        w!("Radio Atlas"),
        WS_POPUP | WS_CLIPCHILDREN,
        x,
        y,
        pw,
        ph,
        None,
        None,
        instance,
        None,
    )?;
    let corner = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner as *const _ as *const _,
        size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
    );

    let edit = CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        w!("EDIT"),
        None,
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        0,
        0,
        0,
        0,
        hwnd,
        None,
        instance,
        None,
    )?;
    SendMessageW(edit, EM_LIMITTEXT, WPARAM(128), LPARAM(0));
    let cue = HSTRING::from("Buscar estação, país ou gênero");
    SendMessageW(edit, EM_SETCUEBANNER, WPARAM(1), LPARAM(cue.as_ptr() as isize));
    EDIT_PROC.set(SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_proc as *const () as isize));

    let store = StateStore::new().ok();
    let saved = store.as_ref().map(|s| s.load());
    let (volume, output, allow_fake_ip, reconnect, recording, addons, eq_preset, subsonic_cfg) = match &saved {
        Some(Ok(state)) => (
            state.volume,
            state.output.clone(),
            state.allow_fake_ip,
            state.reconnect,
            state.recording,
            state.addons.clone(),
            state.eq_preset.clone(),
            state.subsonic.clone().zip(taskbar_radio_atlas_bsk::subsonic::b64_decode(&state.subsonic_secret)),
        ),
        _ => (70, String::new(), false, false, false, Vec::new(), "flat".to_owned(), None),
    };
    let raw = hwnd.0 as isize;
    let player = Player::new(volume, &output, move || {
        let _ = PostMessageW(HWND(raw as _), WM_STATUS, WPARAM(0), LPARAM(0));
    });
    player.set_reconnect(reconnect);
    player.set_recording(recording);
    player.set_addons(addons);
    player.set_subsonic(subsonic_cfg);
    player.set_eq_preset(
        taskbar_radio_atlas_bsk::player::eq::EqPreset::from_name(&eq_preset).map(|p| p.id()).unwrap_or(0),
    );
    let buttons = player.clone();
    let controls = MediaControls::new(hwnd, move |button| match button {
        Button::Play => buttons.resume(),
        Button::Pause => buttons.pause(),
        Button::Stop => buttons.stop(),
        Button::Next => buttons.next(),
        Button::Previous => buttons.previous(),
    })
    .map_err(|e| eprintln!("media controls unavailable: {e}"))
    .ok();

    // Once-a-day update check in the background; the stamp lives in state.json.
    std::thread::spawn(|| {
        if let Ok(store) = StateStore::new() {
            match taskbar_radio_atlas_bsk::update::maybe_check(&store) {
                Ok(Some(release)) => crate::diag::event("update", format!("nova versão {} disponível", release.tag)),
                Ok(None) => {}
                Err(e) => crate::diag::event("update", format!("checagem falhou: {e}")),
            }
        }
    });
    let dpi = GetDpiForWindow(hwnd) as f32;
    let mut globe = Globe::new(taskbar_radio_atlas_bsk::geo::countries());
    globe.set_drag_threshold(GetSystemMetrics(SM_CXDRAG) as f64 * 96.0 / dpi as f64);
    let (tx, rx) = mpsc::channel();
    let mut atlas = Atlas::new();
    let ui_mode_idx = match saved {
        Some(Ok(state)) => {
            let idx = state.ui_mode;
            atlas.apply_mixes(model::derive_mixes(&state.history, epoch_secs()));
            atlas.apply_state(state);
            idx
        }
        Some(Err(_)) | None => {
            atlas.local_error = "Não foi possível carregar as estações salvas".into();
            0
        }
    };
    let theme = Theme::system();
    let app = App {
        hwnd,
        edit,
        edit_font: HFONT::default(),
        edit_dpi: 0.0,
        edit_rect: RECT::default(),
        edit_brush: HBRUSH::default(),
        factory: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
        target: None,
        brush: None,
        logo_bitmap: None,
        video_bitmap: None,
        video_frame_key: 0,
        painter: GlobePainter::new()?,
        fonts: Rc::new(Fonts::new()?),
        globe,
        atlas,
        layout: Layout::default(),
        theme,
        dpi,
        client,
        store,
        allow_fake_ip,
        player: player.clone(),
        controls,
        // The player's starting status, so the first change (even to volume 0) is saved.
        status: player.status(),
        recorded: String::new(),
        clicked: String::new(),
        player_error: String::new(),
        err_expanded: false,
        ui_mode: UiMode::from_u8(ui_mode_idx),
        logo_rows: layout::logo_rows(UiMode::from_u8(ui_mode_idx).word()),
        arrow_cols: layout::arrow_cols(UiMode::from_u8(ui_mode_idx).word()),
        volume,
        volume_pending: false,
        outputs: Vec::new(),
        outputs_loaded: false,
        outputs_error: String::new(),
        menu_open: false,
        menu_scroll: 0.0,
        opened_at: Instant::now(),
        closed_at: None,
        scroll: 0.0,
        hover: Hit::None,
        focus: None,
        focus_visible: false,
        mouse: (-1.0, -1.0),
        tracking: false,
        drag: Drag::None,
        press_key: None,
        tooltip: false,
        copied: false,
        logo: None,
        logo_requested: String::new(),
        country_stamp: None,
        tx,
        rx,
        deferred: Vec::new(),
        immediate: bench,
        opened: bench,
        expanding: false,
        last_track: None,
        lyrics_requested: None,
        last_podcast: None,
    };
    APP.with(|cell| *cell.borrow_mut() = Some(app));
    with_app(|app| {
        app.apply_theme();
        app.relayout();
        if bench {
            app.atlas.world = bench_stations();
            let effects = app.atlas.show_world(false);
            app.run_effects(effects);
        }
        app.sync_globe();
    });
    flush();
    if bench {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let result = run_bench();
        let _ = DestroyWindow(hwnd);
        APP.with(|cell| cell.borrow_mut().take());
        player.quit();
        return result;
    }
    if let Err(e) = crate::widget::start() {
        crate::diag::event("ui", format!("Não foi possível criar o controle da barra: {e}"));
    }
    if open {
        show();
    }
    let mut message = MSG::default();
    while GetMessageW(&mut message, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    APP.with(|cell| cell.borrow_mut().take());
    player.quit();
    Ok(())
}

/// Opens the panel above the widget (or brings it forward), like RadioAtlas.qml openWindow.
pub fn show() {
    with_app(|app| app.open_window());
    unsafe { flush() };
}

/// The widget's left click. A click that itself took focus from the panel (closing it by
/// deactivation a moment ago) leaves it closed, so clicking the widget always toggles.
pub fn toggle() {
    if visible() {
        with_app(|app| app.hide_window());
        unsafe { flush() };
    } else if with_app(|app| app.closed_at.is_none_or(|t| t.elapsed() >= REOPEN_GUARD)) {
        show();
    }
}

/// The bar's middle click: tune a random station without opening the panel; the widget shows
/// its name.
pub fn random() {
    with_app(|app| {
        let effects = app.atlas.tune_random();
        app.scroll = 0.0;
        app.run_effects(effects);
    });
    unsafe { flush() };
}

pub fn visible() -> bool {
    with_app(|app| unsafe { IsWindowVisible(app.hwnd).as_bool() && !IsIconic(app.hwnd).as_bool() })
}

/// The player as the taskbar shows it.
pub fn bar_state() -> Option<crate::bar::State> {
    with_app(|app| Some(app.bar_state()))
}

/// The bar's right click (BarWidget.qml): stop what plays, resume what was stopped, or replay
/// the last station heard.
pub fn stop_or_resume() {
    with_app(|app| app.stop_or_resume());
    unsafe { flush() };
}

/// The bar's wheel: volume in steps of 5.
pub fn bar_volume(step: i32) {
    with_app(|app| app.change_volume(step));
}

pub fn copy_text(text: &str) -> bool {
    with_app(|app| unsafe { copy_to_clipboard(app.hwnd, text).is_ok() })
}

/// Open the panel on the Subsonic search surface (widget menu entry).
pub fn show_subsonic() {
    show();
    with_app(|app| {
        let effects = app.atlas.show_subsonic();
        app.run_effects(effects);
        app.invalidate();
    });
}

/// Open the panel on the local music folder surface (widget menu entry).
pub fn show_local_files() {
    show();
    with_app(|app| {
        app.open_local_files();
        app.invalidate();
    });
}

/// Open the panel on the podcast subscriptions surface (widget menu entry).
pub fn show_podcasts() {
    show();
    with_app(|app| {
        app.open_podcasts();
        app.invalidate();
    });
}

/// Open the panel on the history mixes surface (widget menu entry).
pub fn show_mixes() {
    show();
    with_app(|app| {
        app.refresh_mixes();
        let effects = app.atlas.show_mixes();
        app.run_effects(effects);
        app.invalidate();
    });
}

/// Open the panel on the lyrics surface for the playing track (widget menu entry).
pub fn show_lyrics() {
    show();
    with_app(|app| {
        let effects = app.atlas.show_lyrics();
        app.run_effects(effects);
        app.request_lyrics();
        app.invalidate();
    });
}

/// Re-push the saved reconnect/recording flags into the player (widget menu toggles).
pub fn apply_player_flags() {
    with_app(|app| {
        let (reconnect, recording) = app.saved_flags();
        app.player.set_reconnect(reconnect);
        app.player.set_recording(recording);
    });
}

/// Apply an EQ preset change from the widget menu to the running player.
pub fn apply_eq_preset(preset: u8) {
    with_app(|app| app.player.set_eq_preset(preset));
}

/// Seconds left on the sleep timer, when one is running.
pub fn sleep_left_secs() -> Option<u64> {
    with_app(|app| app.player.status().sleep_left_secs)
}

/// Widget menu: start a 30-minute sleep timer, or cancel the running one.
pub fn cycle_sleep() {
    with_app(|app| {
        if app.player.status().sleep_left_secs.is_some() {
            app.player.set_sleep_timer(None);
        } else {
            app.player.set_sleep_timer(Some(Duration::from_secs(30 * 60)));
        }
    });
    unsafe { flush() };
}

/// Open the playing station's homepage in the default browser.
pub fn open_current_homepage() -> bool {
    with_app(|app| {
        let url = app.player.status().station.map(|s| s.homepage).unwrap_or_default();
        if !model::is_http_url(&url) {
            return false;
        }
        let file = HSTRING::from(url);
        unsafe {
            ShellExecuteW(None, w!("open"), PCWSTR(file.as_ptr()), None, None, SW_SHOWNORMAL);
        }
        true
    })
}

/// Ends the app: saves a pending volume and destroys the window, which ends the message loop.
pub fn quit() {
    with_app(|app| {
        app.flush_volume();
        app.deferred.push(Deferred::Destroy);
    });
    unsafe { flush() };
}

/// The spike's synthetic grid (docs/spikes/globe.md §4), so timings compare across phases.
fn bench_stations() -> Vec<Station> {
    (0..5000)
        .map(|i| Station {
            uuid: format!("s{i}"),
            name: format!("Estação {i}"),
            country_code: "BR".into(),
            latitude: Some(((i * 37) % 17000) as f64 / 100.0 - 85.0),
            longitude: Some(((i * 67) % 36000) as f64 / 100.0 - 180.0),
            ..Default::default()
        })
        .collect()
}

/// Whole-window paint time at the spike's three cameras.
unsafe fn run_bench() -> Result<()> {
    for (scale, latitude, longitude) in [(1.0, 18.0, -20.0), (3.0, 40.0, 10.0), (12.0, 40.0, 10.0)] {
        let mut times = Vec::with_capacity(600);
        for frame in 0..660 {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let elapsed = APP.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let app = borrow.as_mut().expect("app");
                app.globe.camera = Camera { latitude, longitude: longitude + frame as f64 * 0.5, scale };
                let start = Instant::now();
                app.render()?;
                Ok::<f64, windows::core::Error>(start.elapsed().as_secs_f64() * 1000.0)
            })?;
            if frame >= 60 {
                times.push(elapsed);
            }
        }
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        times.sort_by(f64::total_cmp);
        println!("scale {scale}: frame mean {mean:.3} ms, p95 {:.3} ms", times[times.len() * 95 / 100]);
    }
    Ok(())
}

fn with_app<T: Default>(f: impl FnOnce(&mut App) -> T) -> T {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut borrow) => borrow.as_mut().map(f).unwrap_or_default(),
        Err(_) => T::default(),
    })
}

/// Runs calls that re-enter the window procedure, outside the app borrow.
unsafe fn flush() {
    loop {
        let batch = with_app(|app| std::mem::take(&mut app.deferred));
        if batch.is_empty() {
            return;
        }
        for call in batch {
            match call {
                Deferred::EditText(text) => {
                    let edit = with_app(|app| {
                        app.suppress_edit(true);
                        app.edit.0 as isize
                    });
                    let _ = SetWindowTextW(HWND(edit as _), &HSTRING::from(text.as_str()));
                    with_app(|app| app.suppress_edit(false));
                }
                Deferred::Focus(hwnd) => {
                    let _ = SetFocus(hwnd);
                }
                Deferred::Place(hwnd, r) => {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                Deferred::Show(rect) => {
                    let hwnd = HWND(with_app(|app| app.hwnd.0 as isize) as _);
                    if let Some(r) = rect {
                        let _ =
                            SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER);
                    }
                    // A minimized window comes back too.
                    let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
                    let _ = SetForegroundWindow(hwnd);
                    let _ = SetFocus(hwnd);
                }
                Deferred::Hide => {
                    let _ = ShowWindow(HWND(with_app(|app| app.hwnd.0 as isize) as _), SW_HIDE);
                }
                Deferred::Destroy => {
                    let _ = DestroyWindow(HWND(with_app(|app| app.hwnd.0 as isize) as _));
                }
            }
        }
    }
}

thread_local! {
    static SUPPRESS: Cell<bool> = const { Cell::new(false) };
}

impl App {
    fn suppress_edit(&self, on: bool) {
        SUPPRESS.set(on);
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.dpi / 96.0).round() as i32
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    // ---- theme, layout ----

    fn apply_theme(&mut self) {
        self.theme = Theme::system();
        unsafe {
            let dark = BOOL::from(!self.theme.light);
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const _ as *const _,
                size_of::<BOOL>() as u32,
            );
            if !self.edit_brush.is_invalid() {
                let _ = DeleteObject(self.edit_brush);
            }
            self.edit_brush = CreateSolidBrush(colorref(self.theme.control_fill()));
            let _ = InvalidateRect(self.edit, None, true);
        }
        self.invalidate();
    }

    fn edit_font(&mut self) {
        if self.edit_dpi == self.dpi {
            return;
        }
        self.edit_dpi = self.dpi;
        unsafe {
            if !self.edit_font.is_invalid() {
                let _ = DeleteObject(self.edit_font);
            }
            self.edit_font = CreateFontW(
                -self.px(13.0),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                0,
                w!("Segoe UI"),
            );
            SendMessageW(self.edit, WM_SETFONT, WPARAM(self.edit_font.0 as usize), LPARAM(1));
        }
    }

    fn client_size(&self) -> (f32, f32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rect);
        }
        let scale = 96.0 / self.dpi;
        (rect.right as f32 * scale, rect.bottom as f32 * scale)
    }

    fn relayout(&mut self) {
        let (w, h) = self.client_size();
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let tabs: Vec<f32> =
            self.tab_defs().iter().map(|(label, _)| self.fonts.measure(label, &self.fonts.caption)).collect();
        let count = self.fonts.measure(&self.signal_text(), &self.fonts.caption);
        self.layout = Layout::new(w, h, &tabs, count, self.track_visible(), self.arrow_cols);
        let g = self.layout.globe;
        self.globe.set_size(g.w as f64, g.h as f64);
        self.scroll = self.scroll.clamp(0.0, self.layout.max_scroll(self.atlas.display().len()));
        self.clamp_menu_scroll();
        self.edit_font();
        let s = self.layout.search;
        let edit_h = self.px(18.0);
        let top = self.px(s.y) + (self.px(s.h) - edit_h) / 2;
        let rect =
            RECT { left: self.px(s.x + layout::MD), top, right: self.px(s.right() - layout::MD), bottom: top + edit_h };
        if rect != self.edit_rect {
            self.edit_rect = rect;
            self.deferred.push(Deferred::Place(self.edit, rect));
        }
        self.invalidate();
    }

    fn signal_text(&self) -> String {
        let n = self.globe.stations().len();
        if n == 1 {
            "1 sinal".into()
        } else {
            format!("{n} sinais")
        }
    }

    fn track_visible(&self) -> bool {
        self.status.running && !self.status.stopped && !self.track().0.is_empty()
    }

    /// (line, copy text) of the playing track.
    fn track(&self) -> (String, String) {
        let name = self.status.station.as_ref().map_or("", |s| s.name.as_str());
        let parts = model::track_parts(&self.status.title, name);
        if parts.title.is_empty() {
            return (String::new(), String::new());
        }
        if parts.artist.is_empty() {
            (parts.title.clone(), parts.title)
        } else {
            (format!("{} · {}", parts.title, parts.artist), format!("{} - {}", parts.artist, parts.title))
        }
    }

    // ---- globe and effects ----

    /// Stations on the globe follow the catalog and the list on screen.
    fn sync_globe(&mut self) {
        let before = self.globe.stations().len();
        self.globe.set_stations(self.atlas.geo_stations());
        if self.globe.stations().len() != before {
            self.relayout();
        }
        self.sync_marks();
    }

    /// The globe's highlighted signal (playing, else selected) and country.
    fn sync_marks(&mut self) {
        let selected = self
            .status
            .running
            .then(|| self.status.station.as_ref().map(|s| s.uuid.clone()))
            .flatten()
            .or_else(|| self.atlas.selected_station().map(|s| s.uuid.clone()))
            .unwrap_or_default();
        self.globe.set_selected(&selected);
        self.globe.set_active_country(self.atlas.active_country().0);
        self.invalidate();
    }

    fn run_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Fetch(request) => {
                    if let Request::SubsonicSearch(_) = &request {
                        let (tx, hwnd) = (self.tx.clone(), self.hwnd.0 as isize);
                        std::thread::spawn(move || {
                            let result = match &request {
                                Request::SubsonicSearch(text) => {
                                    subsonic_client().and_then(|client| client.search(text, 50))
                                }
                                _ => unreachable!(),
                            };
                            let _ = tx.send(Done::SubsonicSearch(request, result));
                            unsafe {
                                let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
                            }
                        });
                        continue;
                    }
                    if matches!(
                        &request,
                        Request::TrackSearch(_) | Request::TrackContinue(_) | Request::PodcastShows(_)
                    ) {
                        let (tx, hwnd) = (self.tx.clone(), self.hwnd.0 as isize);
                        let filter = if self.atlas.mode() == Mode::VideoSearch {
                            taskbar_radio_atlas_bsk::yt::FILTER_VIDEOS
                        } else {
                            taskbar_radio_atlas_bsk::yt::FILTER_SONGS
                        };
                        std::thread::spawn(move || {
                            let done = match &request {
                                Request::TrackSearch(text) => {
                                    Done::TrackSearch(request.clone(), yt_client().search_page(text, Some(filter)))
                                }
                                Request::TrackContinue(token) => {
                                    Done::TrackSearch(request.clone(), yt_client().search_continuation(token))
                                }
                                Request::PodcastShows(text) => {
                                    Done::PodcastShows(yt_client().search_podcast_shows(text))
                                }
                                _ => unreachable!(),
                            };
                            let _ = tx.send(done);
                            unsafe {
                                let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
                            }
                        });
                        continue;
                    }
                    let (client, tx, hwnd) = (self.client.clone(), self.tx.clone(), self.hwnd.0 as isize);
                    std::thread::spawn(move || {
                        let result = match &request {
                            Request::World => client.world(),
                            Request::Country(code) => client.country(code),
                            Request::Search(text) => client.search(text),
                            Request::Random(excluded) => {
                                client.random(&excluded.iter().map(String::as_str).collect::<Vec<_>>())
                            }
                            Request::Top => client.top("clickcount", 100),
                            Request::Tags => client
                                .tags()
                                .map(|rows| rows.into_iter().map(|r| browse_station(&r.name, r.count, true)).collect()),
                            Request::Languages => client.languages().map(|rows| {
                                rows.into_iter().map(|r| browse_station(&r.name, r.count, false)).collect()
                            }),
                            Request::ByTag(tag) => client.by_tag(tag),
                            Request::ByLanguage(language) => client.by_language(language),
                            // Intercepted before this spawn; kept for exhaustiveness.
                            Request::TrackSearch(_) | Request::TrackContinue(_) | Request::PodcastShows(_) => {
                                Ok(Vec::new())
                            }
                            Request::SubsonicSearch(_) => Ok(Vec::new()),
                        };
                        let _ = tx.send(Done::Fetch(request, result));
                        unsafe {
                            let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
                        }
                    });
                }
                Effect::Play(stations, index) => {
                    self.player_error.clear();
                    self.err_expanded = false;
                    if let Some(station) = stations.get(index) {
                        self.focus_station(station);
                        if let Some(key) = progress_key(&station.url) {
                            let hint = self
                                .store
                                .as_ref()
                                .and_then(|s| s.load().ok())
                                .and_then(|state| {
                                    state.podcast_progress.iter().find(|p| p.url == key).map(|p| p.position_secs)
                                })
                                .unwrap_or(0);
                            self.player.set_resume_hint(hint);
                        }
                    }
                    self.player.set_prefer_video(self.ui_mode == UiMode::Video);
                    self.player.play(stations, index);
                }
                Effect::PlayTracks(tracks, index) => {
                    self.player_error.clear();
                    self.err_expanded = false;
                    self.player.set_prefer_video(self.ui_mode == UiMode::Video);
                    self.player.play_tracks(tracks, index);
                }
                Effect::FetchPodcast(url) => {
                    let (tx, hwnd) = (self.tx.clone(), self.hwnd.0 as isize);
                    std::thread::spawn(move || {
                        let result = taskbar_radio_atlas_bsk::podcasts::fetch_feed(&url).map(|feed| feed.episodes);
                        let _ = tx.send(Done::PodcastFeed(result));
                        unsafe {
                            let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
                        }
                    });
                }
                Effect::FetchPodcastShow(browse_id) => {
                    let (tx, hwnd) = (self.tx.clone(), self.hwnd.0 as isize);
                    std::thread::spawn(move || {
                        let result = yt_client().podcast_show_episodes(&browse_id);
                        let _ = tx.send(Done::PodcastShow(result));
                        unsafe {
                            let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
                        }
                    });
                }
                Effect::PlaySubsonic(songs, index) => {
                    self.player_error.clear();
                    self.err_expanded = false;
                    if let Some(song) = songs.get(index) {
                        let hint = self
                            .store
                            .as_ref()
                            .and_then(|s| s.load().ok())
                            .and_then(|state| {
                                state.podcast_progress.iter().find(|p| p.url == song.id).map(|p| p.position_secs)
                            })
                            .unwrap_or(0);
                        self.player.set_resume_hint(hint);
                    }
                    self.player.set_prefer_video(false);
                    self.player.play_subsonic(songs, index);
                }
                Effect::PlayPodcasts(episodes, index) => {
                    self.player_error.clear();
                    self.err_expanded = false;
                    if let Some(episode) = episodes.get(index) {
                        let hint = self
                            .store
                            .as_ref()
                            .and_then(|s| s.load().ok())
                            .and_then(|state| {
                                state.podcast_progress.iter().find(|p| p.url == episode.url).map(|p| p.position_secs)
                            })
                            .unwrap_or(0);
                        self.player.set_resume_hint(hint);
                    }
                    self.player.set_prefer_video(false);
                    self.player.play_podcasts(episodes, index);
                }
                Effect::SearchText(text) => self.deferred.push(Deferred::EditText(text)),
            }
        }
        self.country_watch();
        self.reveal_selection();
        self.sync_globe();
    }

    /// Spins the globe to a station (or its country), like highlightStationCountry(…, true).
    fn focus_station(&mut self, station: &Station) {
        match (station.latitude, station.longitude) {
            (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() => self.globe.focus_coordinate(lat, lon),
            _ if !station.country_code.is_empty() => self.globe.focus_country(&station.country_code),
            _ => {}
        }
    }

    fn schedule_expansion(&self, delay: u32) {
        if !self.opened {
            return;
        }
        unsafe {
            SetTimer(self.hwnd, TIMER_EXPAND, delay.max(500), None);
        }
    }

    fn expand(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_EXPAND);
        }
        if !self.opened || self.expanding || !self.atlas.can_expand() {
            return;
        }
        self.expanding = true;
        let (client, tx, hwnd) = (self.client.clone(), self.tx.clone(), self.hwnd.0 as isize);
        std::thread::spawn(move || {
            let _ = tx.send(Done::Expand(client.world_more()));
            unsafe {
                let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    /// Watches the browsed country's cache file while a country list shows: background
    /// refreshes rewrite it (RadioAtlas.qml countryCacheFile watcher).
    fn country_watch(&mut self) {
        unsafe {
            if self.atlas.mode() == Mode::Country {
                SetTimer(self.hwnd, TIMER_COUNTRY, 2000, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_COUNTRY);
                self.country_stamp = None;
            }
        }
    }

    fn check_country_cache(&mut self) {
        let code = self.atlas.browsed_country().to_owned();
        if self.atlas.mode() != Mode::Country || code.is_empty() {
            return;
        }
        let stamp = std::fs::metadata(self.client.country_cache_path(&code)).and_then(|m| m.modified()).ok();
        if stamp.is_none() || stamp == self.country_stamp {
            return;
        }
        self.country_stamp = stamp;
        if let Some(rows) = self.client.cached_country(&code) {
            self.atlas.apply_country_cache(&code, rows);
            self.sync_globe();
        }
    }

    fn drain(&mut self) {
        while let Ok(done) = self.rx.try_recv() {
            match done {
                Done::Fetch(request, result) => {
                    if let Err(e) = &result {
                        crate::diag::event("catalog", e);
                    }
                    let world = request == Request::World && result.is_ok();
                    let effects = self.atlas.fetch_done(request, result);
                    if world {
                        self.schedule_expansion(1200);
                    }
                    self.run_effects(effects);
                }
                Done::SubsonicSearch(request, result) => {
                    if let Err(e) = &result {
                        crate::diag::event("catalog", e);
                    }
                    let effects = self.atlas.apply_subsonic_results(request, result);
                    self.run_effects(effects);
                    self.invalidate();
                }
                Done::LocalFiles(result) => {
                    match result {
                        Ok(stations) => self.atlas.apply_local_files(stations),
                        Err(e) => {
                            crate::diag::event("catalog", &e);
                            self.atlas.apply_local_files(Vec::new());
                        }
                    }
                    self.invalidate();
                }
                Done::PodcastFeed(result) => {
                    match result {
                        Ok(episodes) => self.atlas.apply_podcast_feed(episodes),
                        Err(e) => {
                            crate::diag::event("catalog", &e);
                            self.atlas.apply_podcast_error(e);
                        }
                    }
                    self.invalidate();
                }
                Done::Lyrics(key, hit) => {
                    if self.lyrics_requested.as_ref() == Some(&key) {
                        self.atlas.apply_lyrics(key, hit);
                        if self.atlas.mode() == Mode::Lyrics {
                            self.reveal_selection();
                        }
                        self.invalidate();
                    }
                }
                Done::TrackSearch(request, result) => {
                    if let Err(e) = &result {
                        crate::diag::event("catalog", e);
                    }
                    let effects = self.atlas.apply_track_search(request, result);
                    self.run_effects(effects);
                }
                Done::PodcastShows(result) => {
                    if let Err(e) = &result {
                        crate::diag::event("catalog", e);
                    }
                    let effects = self.atlas.apply_podcast_shows(result);
                    self.run_effects(effects);
                }
                Done::PodcastShow(result) => {
                    if let Err(e) = &result {
                        crate::diag::event("catalog", e);
                    }
                    self.atlas.apply_podcast_show_episodes(result);
                }
                // A page that lands after close is dropped, like the original's closed check.
                Done::Expand(_) if !self.opened => self.expanding = false,
                Done::Expand(result) => {
                    self.expanding = false;
                    if let Some(delay) = self.atlas.expansion_done(result) {
                        self.schedule_expansion(delay);
                    }
                    self.sync_globe();
                }
                Done::Logo(uuid, result) => {
                    if uuid == self.logo_requested {
                        self.logo = result.ok().map(|logo| (uuid, logo));
                        // The panel accent follows the station logo while it plays.
                        let accent = self.logo.as_ref().and_then(|(_, logo)| favicon::dominant_color(logo));
                        self.theme.accent = accent.unwrap_or_else(|| Theme::system().accent);
                        self.logo_bitmap = None;
                        self.invalidate();
                    }
                }
                Done::Outputs(result) => {
                    let focused = match self.focus {
                        Some(Hit::OutputRow(i)) => Some(self.output_id(i)),
                        _ => None,
                    };
                    self.outputs_loaded = true;
                    match result {
                        Ok(outputs) => {
                            self.outputs = outputs;
                            self.outputs_error.clear();
                        }
                        Err(_) => {
                            self.outputs.clear();
                            self.outputs_error = "Saídas de áudio indisponíveis".into();
                        }
                    }
                    // Keep keyboard focus on the same device; a vanished one hands it to the
                    // speaker button (RadioAtlas.qml setAudioOutputs).
                    if let Some(id) = focused.flatten() {
                        let row = (0..self.menu_rows()).find(|&i| self.output_id(i).as_deref() == Some(id.as_str()));
                        self.focus = Some(row.map_or(Hit::Output, Hit::OutputRow));
                        if let Some(row) = row {
                            self.reveal_output(row);
                        }
                    }
                    self.clamp_menu_scroll();
                    self.invalidate();
                }
            }
        }
    }

    /// A shorter device list or a taller window must not leave the menu scrolled past its end.
    fn clamp_menu_scroll(&mut self) {
        let (_, list) = self.menu_layout();
        let max = (self.menu_rows() as f32 * layout::OUTPUT_ROW - list.h).max(0.0);
        self.menu_scroll = self.menu_scroll.min(max);
    }

    // ---- player ----

    /// Recompute the history mixes from the persisted plays.
    fn refresh_mixes(&mut self) {
        if let Some(state) = self.store.as_ref().and_then(|s| s.load().ok()) {
            let mixes = model::derive_mixes(&state.history, epoch_secs());
            self.atlas.apply_mixes(mixes);
        }
    }

    fn saved_flags(&self) -> (bool, bool) {
        self.store.as_ref().and_then(|s| s.load().ok()).map(|s| (s.reconnect, s.recording)).unwrap_or((false, false))
    }

    fn open_local_files(&mut self) {
        let effects = self.atlas.show_local_files();
        self.run_effects(effects);
        let dir = self.store.as_ref().and_then(|s| s.load().ok()).map(|state| state.music_dir).unwrap_or_default();
        if dir.trim().is_empty() {
            return;
        }
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.0 as isize);
        std::thread::spawn(move || {
            let result = taskbar_radio_atlas_bsk::locals::scan_dir(std::path::Path::new(&dir));
            let _ = tx.send(Done::LocalFiles(result));
            unsafe {
                let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn open_podcasts(&mut self) {
        let subs = self.store.as_ref().and_then(|s| s.load().ok()).map(|state| state.podcasts).unwrap_or_default();
        let effects = self.atlas.show_podcasts(subs);
        self.run_effects(effects);
    }

    /// Persist the resume position when a podcast stops, pauses or errors out.
    fn track_podcast_progress(&mut self, status: &Status) {
        let Some(station) = status.station.as_ref() else { return };
        let Some(url) = progress_key(&station.url) else { return };
        if status.loaded && !status.paused {
            self.last_podcast = Some((url, status.position_secs));
            return;
        }
        if let Some((saved_url, position)) = self.last_podcast.take() {
            if saved_url == url && position > 0 {
                if let Some(store) = &self.store {
                    let _ = store.save_podcast_progress(&saved_url, position, epoch_secs());
                }
            }
        }
    }

    /// Fetch lyrics for the current track once per artist+title (disc cache inside the fetcher).
    fn request_lyrics(&mut self) {
        let status = self.player.status();
        let Some(station) = status.station.as_ref() else { return };
        if !status.loaded {
            self.lyrics_requested = None;
            return;
        }
        let (artist, title) = if taskbar_radio_atlas_bsk::player::is_video_id(&station.url) {
            (station.tags.clone(), station.name.clone())
        } else {
            let parts = model::track_parts(&status.title, &station.name);
            (parts.artist.clone(), parts.title.clone())
        };
        if artist.trim().is_empty() || title.trim().is_empty() {
            return;
        }
        let key = taskbar_radio_atlas_bsk::lyrics::cache_key(&artist, &title);
        if self.lyrics_requested.as_ref() == Some(&key) {
            return;
        }
        self.lyrics_requested = Some(key.clone());
        let duration = status.duration_secs;
        let (tx, hwnd) = (self.tx.clone(), self.hwnd.0 as isize);
        std::thread::spawn(move || {
            let hit = taskbar_radio_atlas_bsk::lyrics::fetch_cached(&artist, &title, duration);
            let _ = tx.send(Done::Lyrics(key, hit));
            unsafe {
                let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    /// ListenBrainz: a new ICY title closes the previous listen (30 s+) and opens `playing_now`.
    /// Runs only with a saved token; state reads happen once per track change.
    fn scrobble_track(&mut self, status: &Status) {
        let (Some(station), title) = (status.station.as_ref(), status.title.trim()) else { return };
        if title.is_empty() || !status.loaded {
            return;
        }
        let parts = model::track_parts(title, &station.name);
        if parts.artist.is_empty() || parts.title.is_empty() {
            return;
        }
        let key = format!("{}\u{1f}{}", parts.artist, parts.title);
        if self.last_track.as_ref().is_some_and(|t| t.key == key) {
            return;
        }
        let now = Instant::now();
        let epoch = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let previous = self.last_track.replace(LastTrack {
            key,
            artist: parts.artist.clone(),
            title: parts.title.clone(),
            since: now,
            epoch,
        });
        let Some(token) =
            self.store.as_ref().and_then(|s| s.load().ok()).map(|s| s.listenbrainz_token).filter(|t| !t.is_empty())
        else {
            return;
        };
        if let Some(prev) = previous {
            let ms = now.duration_since(prev.since).as_millis() as u64;
            if ms >= 30_000 {
                scrobble::listened(
                    &token,
                    Listen {
                        artist: prev.artist,
                        track: prev.title,
                        album: None,
                        listened_at: prev.epoch,
                        duration_ms: Some(ms),
                    },
                );
            }
        }
        scrobble::playing_now(&token, &parts.artist, &parts.title, None);
    }

    fn on_status(&mut self) {
        let status = self.player.status();
        let uuid = status.station.as_ref().map(|s| s.uuid.clone()).unwrap_or_default();
        if let Some(controls) = &self.controls {
            if let Err(e) = controls.update(&status) {
                eprintln!("media controls: {e}");
            }
        }
        if let Some(store) = &self.store {
            if status.volume != self.status.volume {
                let _ = store.set_volume(status.volume as u32);
            }
            if status.output != self.status.output {
                let _ = store.set_output(&status.output);
            }
            // One history entry per play, once audio arrived (RadioAtlas.qml applyPlayerState).
            if status.loaded && uuid != self.recorded {
                if let Some(station) = &status.station {
                    match store.played(station) {
                        Ok(state) => {
                            self.atlas.apply_state(state);
                            if let Ok(state) = store.record_play(station, epoch_secs()) {
                                let mixes = model::derive_mixes(&state.history, epoch_secs());
                                self.atlas.apply_mixes(mixes);
                            }
                            if self.atlas.local_error == "Não foi possível atualizar o histórico" {
                                self.atlas.local_error.clear();
                            }
                        }
                        Err(_) => self.atlas.local_error = "Não foi possível atualizar o histórico".into(),
                    }
                }
                self.recorded = uuid.clone();
            }
        }
        if !status.running {
            self.recorded.clear();
        }
        let playing = status.running && !status.stopped && status.error.is_empty();
        if playing && uuid != self.clicked {
            self.client.click(&uuid);
            self.clicked = uuid.clone();
        } else if !playing {
            self.clicked.clear();
        }
        self.scrobble_track(&status);
        self.track_podcast_progress(&status);
        self.request_lyrics();
        if self.atlas.mode() == Mode::Lyrics {
            // VOD knows the position; live radio only knows time since the ICY title changed.
            let position_ms = if status.duration_secs.is_some() {
                status.position_secs * 1_000
            } else {
                self.last_track.as_ref().map_or(0, |t| t.since.elapsed().as_millis() as u64)
            };
            if self.atlas.follow_lyrics(position_ms) {
                self.reveal_selection();
            }
        }
        if !self.volume_pending {
            self.volume = status.volume;
        }
        let track_before = self.track_visible();
        let station = status.running.then(|| status.station.clone()).flatten();
        if self.atlas.set_playing(station.clone()) {
            if let Some(station) = &station {
                self.focus_station(station);
            }
            self.reveal_selection();
        }
        if !status.error.is_empty() && status.error != self.status.error {
            crate::diag::event("player", &status.error);
        }
        self.status = status;
        self.request_logo();
        if self.track_visible() != track_before {
            self.relayout();
        }
        self.sync_globe();
        crate::widget::refresh();
    }

    // ---- open, close and the taskbar ----

    /// RadioAtlas.qml openWindow: reload saved stations, fetch the catalog if there is none
    /// yet, restart the catalog growth.
    fn open_window(&mut self) {
        self.opened = true;
        self.opened_at = Instant::now();
        self.deferred.push(Deferred::Show(Some(unsafe { panel_rect() })));
        if let Some(store) = &self.store {
            match store.load() {
                Ok(state) => {
                    self.atlas.apply_state(state);
                    if self.atlas.local_error == "Não foi possível carregar as estações salvas" {
                        self.atlas.local_error.clear();
                    }
                }
                Err(_) => self.atlas.local_error = "Não foi possível carregar as estações salvas".into(),
            }
        }
        self.atlas.fetch_error.clear();
        if self.atlas.world.is_empty() {
            // Restore the remembered UI mode's surface, not always the radio catalog (F13 fix).
            let effects = match self.ui_mode {
                UiMode::Radio => self.atlas.show_world(true),
                UiMode::Music => self.atlas.show_track_search(),
                UiMode::Video => self.atlas.show_video_search(),
                UiMode::Podcast => {
                    let subs = self.podcast_subs();
                    self.atlas.show_podcasts(subs)
                }
            };
            self.scroll = 0.0;
            self.run_effects(effects);
        }
        self.atlas.reset_expansion();
        self.schedule_expansion(800);
        self.focus_catcher();
    }

    /// RadioAtlas.qml close: hide the menu, stop the globe and the catalog growth. Fetches and
    /// playback go on. The graphics device is released while hidden.
    fn hide_window(&mut self) {
        self.opened = false;
        self.menu_open = false;
        self.tooltip = false;
        self.hover = Hit::None;
        self.globe.hidden();
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_EXPAND);
            let _ = KillTimer(self.hwnd, TIMER_TOOLTIP);
            let _ = KillTimer(self.hwnd, TIMER_FOREGROUND);
        }
        self.target = None;
        self.brush = None;
        self.logo_bitmap = None;
        self.painter.reset();
        self.deferred.push(Deferred::Hide);
    }

    fn bar_state(&self) -> crate::bar::State {
        let s = &self.status;
        let name = s.station.as_ref().map(|st| st.name.clone()).unwrap_or_default();
        crate::bar::State {
            running: s.running,
            stopped: s.stopped,
            paused: s.paused,
            muted: s.muted,
            volume: self.volume,
            loaded: s.loaded,
            title: if s.title.is_empty() { name.clone() } else { s.title.clone() },
            name,
            error: s.error.clone(),
        }
    }

    fn stop_or_resume(&mut self) {
        let s = self.player.status();
        if s.running && !s.stopped {
            self.stop();
        } else if s.running {
            self.player_error.clear();
            self.err_expanded = false;
            self.player.toggle();
        } else if !self.atlas.recent.is_empty() {
            // The original's "resume": the last station heard, with the history as the queue.
            self.run_effects(vec![Effect::Play(self.atlas.recent.clone(), 0)]);
        }
    }

    fn request_logo(&mut self) {
        let station = self.status.station.as_ref().filter(|_| self.status.running && !self.status.stopped);
        let (uuid, url) = station.map(|s| (s.uuid.clone(), s.favicon.clone())).unwrap_or_default();
        if uuid == self.logo_requested {
            return;
        }
        self.logo_requested = uuid.clone();
        self.logo = None;
        self.logo_bitmap = None;
        if url.is_empty() {
            return;
        }
        let (tx, hwnd, allow) = (self.tx.clone(), self.hwnd.0 as isize, self.allow_fake_ip);
        std::thread::spawn(move || {
            let _ = tx.send(Done::Logo(uuid, favicon::fetch(&url, LOGO_PIXELS, allow)));
            unsafe {
                let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn set_volume(&mut self, volume: i32) {
        self.volume = volume.clamp(0, 100) as u8;
        self.volume_pending = true;
        unsafe {
            SetTimer(self.hwnd, TIMER_VOLUME, 90, None);
        }
        self.invalidate();
    }

    fn flush_volume(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_VOLUME);
        }
        if self.volume_pending {
            self.volume_pending = false;
            self.player.set_volume(self.volume);
            // Saved now as well: the status echo may never arrive if the window closes first.
            if let Some(store) = &self.store {
                let _ = store.set_volume(self.volume as u32);
            }
        }
    }

    fn play_selected(&mut self) {
        if let Some(effect) = self.atlas.activate_selected() {
            self.run_effects(vec![effect]);
        }
    }

    fn play_pause(&mut self) {
        if self.status.running {
            self.player_error.clear();
            self.err_expanded = false;
            self.player.toggle();
        } else {
            self.play_selected();
        }
    }

    fn stop(&mut self) {
        self.atlas.stop_requested();
        self.player_error.clear();
        self.err_expanded = false;
        self.player.stop();
    }

    fn toggle_favorite(&mut self, station: Station) {
        // Browse rows (tag:/lang:) are navigation, not stations: never persist them as favorites.
        if station.uuid.starts_with("tag:")
            || station.uuid.starts_with("lang:")
            || station.uuid.starts_with("lyr:")
            || station.uuid.starts_with("mix:")
            || station.uuid.starts_with("podfeed:")
        {
            return;
        }
        let Some(store) = &self.store else {
            self.atlas.local_error = "Não foi possível atualizar o favorito".into();
            return;
        };
        match store.toggle_favorite(&station) {
            Ok(state) => {
                self.atlas.apply_state(state);
                if self.atlas.local_error == "Não foi possível atualizar o favorito" {
                    self.atlas.local_error.clear();
                }
            }
            Err(_) => self.atlas.local_error = "Não foi possível atualizar o favorito".into(),
        }
        self.sync_globe();
    }

    fn toggle_menu(&mut self) {
        self.menu_open = !self.menu_open;
        if self.menu_open {
            self.menu_scroll = 0.0;
            let (tx, hwnd) = (self.tx.clone(), self.hwnd.0 as isize);
            std::thread::spawn(move || {
                let _ = tx.send(Done::Outputs(player::outputs()));
                unsafe {
                    let _ = PostMessageW(HWND(hwnd as _), WM_DONE, WPARAM(0), LPARAM(0));
                }
            });
        }
        self.invalidate();
    }

    /// Output id of a menu row: row 0 is the system default ("").
    fn output_id(&self, index: usize) -> Option<String> {
        match index {
            0 => Some(String::new()),
            i => self.outputs.get(i - 1).map(|o| o.id.clone()),
        }
    }

    fn choose_output(&mut self, index: usize) {
        let Some(id) = self.output_id(index) else { return };
        match self.player.set_output(&id) {
            Ok(()) => {
                self.menu_open = false;
                self.player_error.clear();
                self.err_expanded = false;
                if let Some(store) = &self.store {
                    let _ = store.set_output(&id);
                }
            }
            Err(_) => self.player_error = "Não foi possível trocar a saída de áudio".into(),
        }
        self.invalidate();
    }

    /// Scrolls the output menu so `row` is visible.
    fn reveal_output(&mut self, row: usize) {
        let top = row as f32 * layout::OUTPUT_ROW;
        let (_, list) = self.menu_layout();
        let max = (self.menu_rows() as f32 * layout::OUTPUT_ROW - list.h).max(0.0);
        self.menu_scroll = self.menu_scroll.min(top).max(top + layout::OUTPUT_ROW - list.h).clamp(0.0, max);
    }

    /// Identity of the row behind a list or menu hit.
    fn hit_key(&self, hit: Hit) -> Option<String> {
        match hit {
            Hit::Row(i) | Hit::RowFavorite(i) => self.atlas.display().get(i).map(|s| s.uuid.clone()),
            Hit::OutputRow(i) => self.output_id(i),
            _ => None,
        }
    }

    fn output_label(&self) -> String {
        if self.status.output.is_empty() {
            return "Padrão do sistema".into();
        }
        self.outputs
            .iter()
            .find(|o| o.id == self.status.output)
            .map_or_else(|| self.status.output.clone(), |o| o.label.clone())
    }

    fn copy_track(&mut self) {
        let text = self.track().1;
        if text.is_empty() {
            return;
        }
        unsafe {
            if copy_to_clipboard(self.hwnd, &text).is_ok() {
                self.copied = true;
                SetTimer(self.hwnd, TIMER_COPIED, 1200, None);
            }
        }
        self.invalidate();
    }

    // ---- list ----

    /// Scrolls the selected row into view (ListView.Contain).
    fn reveal_selection(&mut self) {
        let count = self.atlas.display().len();
        if let Some(index) = self.atlas.selected() {
            let top = index as f32 * layout::ROW;
            if top < self.scroll {
                self.scroll = top;
            } else if top + layout::ROW > self.scroll + self.layout.list.h {
                self.scroll = top + layout::ROW - self.layout.list.h;
            }
        }
        self.scroll = self.scroll.clamp(0.0, self.layout.max_scroll(count));
    }

    fn scrollbar(&self) -> Option<(Rect, Rect)> {
        let l = &self.layout.list;
        let content = self.atlas.display().len() as f32 * layout::ROW;
        if content <= l.h {
            return None;
        }
        let track = Rect::new(l.right() - layout::SCROLLBAR - 2.0, l.y + 2.0, layout::SCROLLBAR, l.h - 4.0);
        let thumb_h = (track.h * l.h / content).max(24.0);
        let thumb_y = track.y + (track.h - thumb_h) * (self.scroll / (content - l.h));
        Some((track, Rect::new(track.x, thumb_y, track.w, thumb_h)))
    }

    // ---- hit testing ----

    fn menu_rows(&self) -> usize {
        1 + self.outputs.len()
    }

    /// The menu and its list; an extra line holds the empty-state text.
    fn menu_layout(&self) -> (Rect, Rect) {
        let empty = self.outputs_loaded && self.outputs.is_empty();
        self.layout.output_menu(self.menu_rows() + empty as usize)
    }

    /// Thin seek strip along the player panel's bottom edge (VOD only; accent fill by progress).
    fn seek_rect(&self) -> Rect {
        let p = self.layout.player;
        Rect::new(p.x, p.y + p.h - 3.0, p.w, 3.0)
    }

    fn hit(&self, x: f32, y: f32) -> Hit {
        let l = &self.layout;
        if self.menu_open {
            let (menu, list) = self.menu_layout();
            if menu.contains(x, y) {
                if list.contains(x, y) {
                    let index = ((y - list.y + self.menu_scroll) / layout::OUTPUT_ROW) as usize;
                    if index < self.menu_rows() {
                        return Hit::OutputRow(index);
                    }
                }
                return Hit::Menu;
            }
        }
        for (rect, hit) in [(l.search, Hit::Search), (l.random, Hit::Random)] {
            if rect.contains(x, y) {
                return hit;
            }
        }
        for (hit, rect) in [(Hit::ModePrev, l.mode_arrows.first()), (Hit::ModeNext, l.mode_arrows.get(1))] {
            if let Some(rect) = rect {
                if rect.contains(x, y) {
                    return hit;
                }
            }
        }
        if l.globe.contains(x, y) {
            return Hit::Globe;
        }
        for (i, tab) in l.tabs.iter().enumerate() {
            if tab.contains(x, y) {
                return Hit::Tab(i);
            }
        }
        if l.list.contains(x, y) {
            if let Some((track, _)) = self.scrollbar() {
                if x >= track.x - 2.0 {
                    return Hit::Scrollbar;
                }
            }
            if let Some(row) = l.row_at(y, self.scroll, self.atlas.display().len()) {
                let star = Rect::new(l.list.right() - layout::EDGE - layout::CONTROL, 0.0, layout::CONTROL, f32::MAX);
                let star_ok = self.atlas.mode() != Mode::Lyrics && x >= star.x;
                return if star_ok { Hit::RowFavorite(row) } else { Hit::Row(row) };
            }
            return Hit::None;
        }
        if self.status.duration_secs.is_some_and(|d| d > 0) && self.seek_rect().contains(x, y) {
            return Hit::Seek;
        }
        let text_x = self.player_text_x();
        let track_w = self.fonts.measure(&self.track().0, &self.fonts.small).min(l.track.right() - text_x);
        let playing_uuid = self.status.station.as_ref().map_or("", |s| s.uuid.as_str());
        for (rect, hit, enabled) in [
            (Rect { x: text_x, w: track_w, ..l.track }, Hit::Track, self.track_visible()),
            (
                Rect { x: text_x, w: l.status.right() - text_x, ..l.status },
                Hit::Track,
                !self.player_error.is_empty() || !self.status.error.is_empty(),
            ),
            (l.playing_favorite, Hit::PlayingFavorite, self.status.running && !playing_uuid.is_empty()),
            (l.previous, Hit::Previous, true),
            (l.play, Hit::PlayPause, true),
            (l.next, Hit::Next, true),
            (l.stop, Hit::Stop, true),
            (l.mute, Hit::Mute, true),
            (l.slider, Hit::Slider, true),
            (l.output, Hit::Output, true),
        ] {
            if enabled && rect.contains(x, y) {
                return hit;
            }
        }
        Hit::None
    }

    fn tooltip_text(&self, hit: Hit) -> Option<String> {
        let favorite = |uuid: &str| self.atlas.is_favorite(uuid);
        Some(match hit {
            Hit::Search => "Buscar estação, país ou gênero (/)".into(),
            Hit::Random => "Sintonizar ao acaso (R)".into(),
            Hit::RowFavorite(i) => {
                let uuid = self.atlas.display().get(i).map_or("", |s| s.uuid.as_str());
                if favorite(uuid) { "Remover favorito" } else { "Adicionar favorito" }.into()
            }
            Hit::Track if self.copied => format!("Copiado: {}", self.track().1),
            Hit::Track => format!("Copiar: {}", self.track().1),
            Hit::PlayingFavorite => {
                let uuid = self.status.station.as_ref().map_or("", |s| s.uuid.as_str());
                if favorite(uuid) {
                    "Remover a estação tocando dos favoritos"
                } else {
                    "Adicionar a estação tocando aos favoritos"
                }
                .into()
            }
            Hit::Previous => "Estação anterior".into(),
            Hit::PlayPause if self.status.running && !self.status.error.is_empty() => "Tentar de novo".into(),
            Hit::PlayPause if self.status.running && !self.status.paused && !self.status.stopped => "Pausar".into(),
            Hit::PlayPause => "Tocar (Espaço)".into(),
            Hit::Next => "Próxima estação".into(),
            Hit::Stop => "Parar".into(),
            Hit::Mute if self.status.muted => "Ativar som".into(),
            Hit::Mute => "Silenciar (M)".into(),
            Hit::Output if self.outputs_loaded || !self.status.output.is_empty() => {
                format!("Saída de áudio: {}", self.output_label())
            }
            Hit::Output => "Escolher saída de áudio".into(),
            _ => return None,
        })
    }

    // ---- actions ----

    fn tab_defs(&self) -> Vec<(&'static str, TabAct)> {
        match self.ui_mode {
            UiMode::Radio => vec![
                ("Mundo", TabAct::World),
                ("Top", TabAct::Trending),
                ("Gêneros", TabAct::Tags),
                ("Idiomas", TabAct::Languages),
                ("Favoritos", TabAct::Favorites),
                ("Recentes", TabAct::Recent),
            ],
            UiMode::Music => vec![
                ("Músicas", TabAct::TrackSearch),
                ("Letra", TabAct::Lyrics),
                ("Favoritos", TabAct::TrackFavorites),
                ("Recentes", TabAct::TrackRecent),
            ],
            UiMode::Video => vec![
                ("Vídeos", TabAct::VideoSearch),
                ("Letra", TabAct::Lyrics),
                ("Favoritos", TabAct::VideoFavorites),
                ("Recentes", TabAct::VideoRecent),
            ],
            UiMode::Podcast => vec![
                ("Assinaturas", TabAct::Podcasts),
                ("Episódios", TabAct::Episodes),
                ("Buscar", TabAct::PodcastSearch),
                ("Recentes", TabAct::PodRecent),
            ],
        }
    }

    fn active_tab(&self) -> usize {
        match self.ui_mode {
            UiMode::Radio => match self.atlas.mode() {
                Mode::Trending => 1,
                Mode::Tags => 2,
                Mode::Languages => 3,
                Mode::RadioFavorites | Mode::Favorites => 4,
                Mode::RadioRecent | Mode::Recent => 5,
                _ => 0,
            },
            UiMode::Music => match self.atlas.mode() {
                Mode::Lyrics => 1,
                Mode::TrackFavorites => 2,
                Mode::TrackRecent => 3,
                _ => 0,
            },
            UiMode::Video => match self.atlas.mode() {
                Mode::Lyrics => 1,
                Mode::VideoFavorites => 2,
                Mode::VideoRecent => 3,
                _ => 0,
            },
            UiMode::Podcast => match self.atlas.mode() {
                Mode::PodcastEpisodes => 1,
                Mode::PodcastSearch => 2,
                Mode::PodRecent => 3,
                _ => 0,
            },
        }
    }

    fn podcast_subs(&self) -> Vec<crate::podcasts::FeedSub> {
        self.store.as_ref().and_then(|s| s.load().ok()).map(|st| st.podcasts).unwrap_or_default()
    }

    fn set_ui_mode(&mut self, mode: UiMode) {
        if mode == self.ui_mode {
            return;
        }
        self.ui_mode = mode;
        self.logo_rows = layout::logo_rows(mode.word());
        self.arrow_cols = layout::arrow_cols(mode.word());
        if let Some(store) = &self.store {
            let _ = store.set_ui_mode(mode as u8);
        }
        self.scroll = 0.0;
        let effects = match mode {
            UiMode::Radio => self.atlas.show_world(true),
            UiMode::Music => self.atlas.show_track_search(),
            UiMode::Video => self.atlas.show_video_search(),
            UiMode::Podcast => {
                let subs = self.podcast_subs();
                self.atlas.show_podcasts(subs)
            }
        };
        self.relayout();
        self.run_effects(effects);
    }

    fn activate(&mut self, hit: Hit) {
        match hit {
            Hit::Search => self.focus_search(),
            Hit::Random => {
                let effects = self.atlas.tune_random();
                self.run_effects(effects);
            }
            Hit::ModePrev => self.set_ui_mode(self.ui_mode.prev()),
            Hit::ModeNext => self.set_ui_mode(self.ui_mode.next()),
            Hit::Tab(i) => {
                let act = self.tab_defs().get(i).map(|d| d.1);
                let effects = match act {
                    Some(TabAct::World) => self.atlas.show_world(true),
                    Some(TabAct::Trending) => self.atlas.show_trending(),
                    Some(TabAct::Tags) => self.atlas.show_tags(),
                    Some(TabAct::Languages) => self.atlas.show_languages(),
                    Some(TabAct::Favorites) => self.atlas.show_saved_kind(Mode::RadioFavorites, model::KIND_RADIO),
                    Some(TabAct::Recent) => self.atlas.show_saved_kind(Mode::RadioRecent, model::KIND_RADIO),
                    Some(TabAct::TrackSearch) => self.atlas.show_track_search(),
                    Some(TabAct::VideoSearch) => self.atlas.show_video_search(),
                    Some(TabAct::Lyrics) => self.atlas.show_lyrics(),
                    Some(TabAct::TrackFavorites) => self.atlas.show_saved_kind(Mode::TrackFavorites, model::KIND_TRACK),
                    Some(TabAct::TrackRecent) => self.atlas.show_saved_kind(Mode::TrackRecent, model::KIND_TRACK),
                    Some(TabAct::VideoFavorites) => self.atlas.show_saved_kind(Mode::VideoFavorites, model::KIND_VIDEO),
                    Some(TabAct::VideoRecent) => self.atlas.show_saved_kind(Mode::VideoRecent, model::KIND_VIDEO),
                    Some(TabAct::Podcasts) => {
                        let subs = self.podcast_subs();
                        self.atlas.show_podcasts(subs)
                    }
                    Some(TabAct::Episodes) => self.atlas.show_episodes(),
                    Some(TabAct::PodcastSearch) => self.atlas.show_podcast_search(),
                    Some(TabAct::PodRecent) => self.atlas.show_saved_kind(Mode::PodRecent, model::KIND_PODCAST),
                    None => Vec::new(),
                };
                self.scroll = 0.0;
                self.run_effects(effects);
            }
            Hit::Row(i) => {
                self.atlas.set_selection(Some(i), false);
                self.atlas.keyboard_selection = false;
                self.focus_catcher();
                self.play_selected();
            }
            Hit::RowFavorite(i) => {
                if let Some(station) = self.atlas.display().get(i).cloned() {
                    self.toggle_favorite(station);
                }
            }
            Hit::Track => {
                if !self.player_error.is_empty() || !self.status.error.is_empty() {
                    self.err_expanded = !self.err_expanded;
                } else {
                    self.copy_track();
                }
            }
            Hit::PlayingFavorite => {
                if let Some(station) = self.status.station.clone() {
                    self.toggle_favorite(station);
                }
            }
            Hit::Previous => {
                self.player_error.clear();
                self.err_expanded = false;
                self.player.previous();
            }
            Hit::PlayPause => self.play_pause(),
            Hit::Next => {
                self.player_error.clear();
                self.err_expanded = false;
                self.player.next();
            }
            Hit::Stop => self.stop(),
            Hit::Mute => self.player.toggle_mute(),
            Hit::Output => self.toggle_menu(),
            Hit::OutputRow(i) => self.choose_output(i),
            _ => {}
        }
        self.invalidate();
    }

    /// Escape: hide; the app stays in the taskbar (RadioAtlas.qml dismiss).
    fn dismiss(&mut self) {
        self.hide_window();
    }

    fn focus_search(&mut self) {
        self.focus = Some(Hit::Search);
        self.deferred.push(Deferred::Focus(self.edit));
        unsafe {
            SendMessageW(self.edit, EM_SETSEL, WPARAM(0), LPARAM(-1));
        }
        self.invalidate();
    }

    fn focus_catcher(&mut self) {
        self.focus = None;
        self.focus_visible = false;
        self.deferred.push(Deferred::Focus(self.hwnd));
        self.invalidate();
    }

    fn move_focus(&mut self, back: bool) {
        let current = self.focus.unwrap_or(Hit::None);
        let mut index = FOCUS_ORDER.iter().position(|&h| h == current).unwrap_or(5);
        loop {
            index = (index + if back { FOCUS_ORDER.len() - 1 } else { 1 }) % FOCUS_ORDER.len();
            let hit = FOCUS_ORDER[index];
            let skip = hit == Hit::PlayingFavorite
                && !(self.status.running && self.status.station.as_ref().is_some_and(|s| !s.uuid.is_empty()));
            if !skip {
                break;
            }
        }
        match FOCUS_ORDER[index] {
            Hit::Search => self.focus_search(),
            Hit::None => self.focus_catcher(),
            hit => {
                self.focus = Some(hit);
                self.deferred.push(Deferred::Focus(self.hwnd));
            }
        }
        self.focus_visible = true;
        self.invalidate();
    }

    fn change_volume(&mut self, step: i32) {
        self.set_volume(self.volume as i32 + step);
    }

    /// Keys for the main window (RadioAtlas.qml:1514-1580). Returns true when handled.
    fn key(&mut self, vk: VIRTUAL_KEY) -> bool {
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        if self.menu_open {
            match vk {
                VK_ESCAPE => {
                    self.menu_open = false;
                    self.focus_catcher();
                    return true;
                }
                VK_UP | VK_DOWN => {
                    let rows = self.menu_rows();
                    let current = match self.focus {
                        Some(Hit::OutputRow(i)) => i as isize,
                        _ => -1,
                    };
                    let next = (current + if vk == VK_UP { -1 } else { 1 }).rem_euclid(rows as isize) as usize;
                    self.focus = Some(Hit::OutputRow(next));
                    self.focus_visible = true;
                    self.reveal_output(next);
                    self.invalidate();
                    return true;
                }
                VK_RETURN | VK_SPACE => {
                    if let Some(Hit::OutputRow(i)) = self.focus {
                        self.choose_output(i);
                        self.focus = Some(Hit::Output);
                        return true;
                    }
                }
                _ => {}
            }
        }
        if vk == VK_TAB {
            self.move_focus(shift);
            return true;
        }
        // A focused control takes Enter/Space (and arrows, for the slider).
        if let Some(hit) = self.focus.filter(|h| !matches!(h, Hit::OutputRow(_))) {
            match vk {
                VK_RETURN | VK_SPACE => {
                    self.activate(hit);
                    return true;
                }
                VK_LEFT | VK_DOWN if hit == Hit::Slider => {
                    self.change_volume(-1);
                    return true;
                }
                VK_RIGHT | VK_UP if hit == Hit::Slider => {
                    self.change_volume(1);
                    return true;
                }
                _ => {}
            }
        }
        match vk {
            VK_ESCAPE => self.dismiss(),
            VK_UP | VK_DOWN => {
                self.focus = None;
                self.atlas.move_selection(if vk == VK_UP { -1 } else { 1 });
                self.reveal_selection();
                self.sync_marks();
            }
            VK_RETURN => self.play_selected(),
            VK_SPACE => self.play_pause(),
            VK_O => {
                let effects = if self.atlas.mode() == Mode::LocalFiles {
                    self.atlas.show_world(false)
                } else {
                    self.open_local_files();
                    Vec::new()
                };
                self.run_effects(effects);
            }
            VK_P => {
                let effects = if matches!(self.atlas.mode(), Mode::Podcasts | Mode::PodcastEpisodes) {
                    self.atlas.show_world(false)
                } else {
                    self.open_podcasts();
                    Vec::new()
                };
                self.run_effects(effects);
            }
            VK_M => {
                let effects = if matches!(self.atlas.mode(), Mode::Mixes | Mode::MixList) {
                    self.atlas.show_world(false)
                } else {
                    self.refresh_mixes();
                    self.atlas.show_mixes()
                };
                self.run_effects(effects);
            }
            VK_L => {
                let effects = if self.atlas.mode() == Mode::Lyrics {
                    self.atlas.show_world(false)
                } else {
                    self.atlas.show_lyrics()
                };
                self.run_effects(effects);
                if self.atlas.mode() == Mode::Lyrics {
                    self.request_lyrics();
                }
            }
            VK_LEFT | VK_RIGHT => {
                if let Some(dur) = self.status.duration_secs {
                    let target = if vk == VK_LEFT {
                        self.status.position_secs.saturating_sub(10)
                    } else {
                        (self.status.position_secs + 10).min(dur)
                    };
                    self.player.seek_to(target);
                }
            }
            _ => return false,
        }
        self.invalidate();
        true
    }

    fn char(&mut self, c: char) {
        match c {
            '/' => self.focus_search(),
            'r' | 'R' => {
                let effects = self.atlas.tune_random();
                self.run_effects(effects);
            }
            '+' | '=' => self.change_volume(5),
            '-' => self.change_volume(-5),
            'm' | 'M' => self.player.toggle_mute(),
            'f' | 'F' => {
                if let Some(station) = self.atlas.selected_station().cloned() {
                    self.toggle_favorite(station);
                }
            }
            _ => {}
        }
    }

    /// Keys typed in the search box (RadioAtlas.qml:1514-1530 and SearchField.qml).
    fn edit_key(&mut self, vk: VIRTUAL_KEY) -> bool {
        match vk {
            VK_ESCAPE => {
                if self.menu_open {
                    self.menu_open = false;
                    self.invalidate();
                } else if self.edit_text().is_empty() {
                    self.dismiss();
                } else {
                    unsafe {
                        let _ = KillTimer(self.hwnd, TIMER_SEARCH);
                    }
                    // Whitespace-only text never reached the search state, so clear the field here.
                    self.deferred.push(Deferred::EditText(String::new()));
                    let effects = self.atlas.show_world(true);
                    self.scroll = 0.0;
                    self.run_effects(effects);
                }
                true
            }
            VK_RETURN => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_SEARCH);
                }
                let text = self.edit_text();
                let effects = self.atlas.search(&text);
                self.scroll = 0.0;
                self.run_effects(effects);
                true
            }
            VK_TAB => {
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                self.move_focus(shift);
                true
            }
            _ => false,
        }
    }

    fn edit_text(&self) -> String {
        unsafe {
            let mut buffer = [0u16; 160];
            let n = GetWindowTextW(self.edit, &mut buffer);
            String::from_utf16_lossy(&buffer[..n.max(0) as usize])
        }
    }

    fn edit_changed(&mut self) {
        if SUPPRESS.get() {
            return;
        }
        let text = self.edit_text();
        if matches!(self.ui_mode, UiMode::Music | UiMode::Video | UiMode::Podcast)
            || matches!(self.atlas.mode(), Mode::TrackSearch | Mode::VideoSearch | Mode::SubsonicSearch)
        {
            // No local preview for remote searches: debounced remote fetch only.
            unsafe {
                if text.trim().is_empty() {
                    let _ = KillTimer(self.hwnd, TIMER_SEARCH);
                } else {
                    SetTimer(self.hwnd, TIMER_SEARCH, 300, None);
                }
            }
            return;
        }
        let (ok, effects) = self.atlas.preview_search(&text);
        self.scroll = 0.0;
        self.run_effects(effects);
        unsafe {
            if ok {
                SetTimer(self.hwnd, TIMER_SEARCH, 300, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_SEARCH);
            }
        }
    }

    // ---- mouse ----

    fn globe_point(&self, x: f32, y: f32) -> (f64, f64) {
        ((x - self.layout.globe.x) as f64, (y - self.layout.globe.y) as f64)
    }

    fn globe_events(&mut self, events: Vec<Event>) {
        for event in events {
            match event {
                Event::StationActivated(station) => {
                    let effects = self.atlas.activate_map_station(&station.uuid);
                    self.run_effects(effects);
                }
                Event::CountryActivated { code, name } => {
                    let effects = self.atlas.browse_country(&code, &name);
                    self.scroll = 0.0;
                    self.run_effects(effects);
                    self.focus_catcher();
                }
                Event::InteractionStarted => {
                    self.atlas.keyboard_selection = false;
                    self.focus_catcher();
                }
                Event::PointerMoved => self.atlas.keyboard_selection = false,
            }
        }
        self.invalidate();
    }

    fn slider_volume(&self, x: f32) -> i32 {
        let s = self.layout.slider;
        let span = (s.w - layout::KNOB).max(1.0);
        (((x - s.x - layout::KNOB / 2.0) / span) * 100.0).round() as i32
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        let moved = (x, y) != self.mouse;
        self.mouse = (x, y);
        let now = Instant::now();
        match self.drag {
            Drag::Globe => {
                let (gx, gy) = self.globe_point(x, y);
                let events = self.globe.pointer_move(gx, gy, now);
                self.globe_events(events);
                return;
            }
            Drag::Slider => {
                self.set_volume(self.slider_volume(x));
                return;
            }
            Drag::Scroll { grab } => {
                if let Some((track, thumb)) = self.scrollbar() {
                    let count = self.atlas.display().len();
                    let ratio = (y - grab - track.y) / (track.h - thumb.h).max(1.0);
                    self.scroll = (ratio * self.layout.max_scroll(count)).clamp(0.0, self.layout.max_scroll(count));
                    self.invalidate();
                }
                return;
            }
            _ => {}
        }
        let hit = self.hit(x, y);
        if hit == Hit::Globe {
            let (gx, gy) = self.globe_point(x, y);
            let events = self.globe.pointer_move(gx, gy, now);
            self.globe_events(events);
        } else if self.hover == Hit::Globe {
            self.globe.pointer_leave();
        }
        // Hovering a row selects it once the pointer really moved (RadioAtlas.qml:1959-1978).
        if let Hit::Row(i) = hit {
            if moved && (self.atlas.selected() != Some(i) || self.atlas.keyboard_selection) {
                self.atlas.set_selection(Some(i), false);
                self.atlas.keyboard_selection = false;
                self.sync_marks();
            }
        }
        if hit != self.hover {
            self.hover = hit;
            self.tooltip = false;
            unsafe {
                if self.tooltip_text(hit).is_some() {
                    SetTimer(self.hwnd, TIMER_TOOLTIP, TOOLTIP_DELAY, None);
                } else {
                    let _ = KillTimer(self.hwnd, TIMER_TOOLTIP);
                }
            }
            self.invalidate();
        }
    }

    fn button_down(&mut self, x: f32, y: f32) {
        self.tooltip = false;
        let hit = self.hit(x, y);
        if self.menu_open && !matches!(hit, Hit::Menu | Hit::OutputRow(_) | Hit::Output) {
            // A click outside the menu only closes it.
            self.menu_open = false;
            self.invalidate();
            return;
        }
        if hit != Hit::Search {
            self.focus_catcher();
        }
        unsafe {
            SetCapture(self.hwnd);
        }
        match hit {
            Hit::Globe => {
                let (gx, gy) = self.globe_point(x, y);
                let events = self.globe.pointer_down(gx, gy);
                self.globe_events(events);
                self.drag = Drag::Globe;
            }
            Hit::Seek => {
                let r = self.seek_rect();
                if let Some(d) = self.status.duration_secs {
                    self.player.seek_to((((x - r.x) / r.w).clamp(0.0, 1.0) * d as f32) as u64);
                }
            }
            Hit::Slider => {
                self.drag = Drag::Slider;
                self.set_volume(self.slider_volume(x));
            }
            Hit::Scrollbar => {
                if let Some((_, thumb)) = self.scrollbar() {
                    let grab = if thumb.contains(x, y) { y - thumb.y } else { thumb.h / 2.0 };
                    self.drag = Drag::Scroll { grab };
                    self.mouse_move(x, y);
                }
            }
            Hit::None | Hit::Menu => self.drag = Drag::None,
            hit => {
                self.press_key = self.hit_key(hit);
                self.drag = Drag::Press(hit);
            }
        }
        self.invalidate();
    }

    fn button_up(&mut self, x: f32, y: f32) {
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        unsafe {
            let _ = ReleaseCapture();
        }
        match drag {
            Drag::Globe => {
                let (gx, gy) = self.globe_point(x, y);
                let events = self.globe.pointer_up(gx, gy, Instant::now());
                self.globe_events(events);
            }
            Drag::Slider => self.flush_volume(),
            Drag::Press(hit) if self.hit(x, y) == hit && self.hit_key(hit) == self.press_key => self.activate(hit),
            _ => {}
        }
        self.invalidate();
    }

    fn wheel(&mut self, x: f32, y: f32, delta: f64) {
        let hit = self.hit(x, y);
        match hit {
            Hit::Globe => {
                let events = self.globe.wheel(delta);
                self.globe_events(events);
            }
            Hit::Menu | Hit::OutputRow(_) => {
                let (_, list) = self.menu_layout();
                let max = (self.menu_rows() as f32 * layout::OUTPUT_ROW - list.h).max(0.0);
                self.menu_scroll = (self.menu_scroll - delta as f32 / 120.0 * 48.0).clamp(0.0, max);
            }
            _ if self.layout.list.contains(x, y) => {
                let max = self.layout.max_scroll(self.atlas.display().len());
                self.scroll = (self.scroll - delta as f32 / 120.0 * 3.0 * 32.0).clamp(0.0, max);
                self.mouse = (-1.0, -1.0);
            }
            _ => return,
        }
        self.invalidate();
    }

    fn cursor(&self) -> PCWSTR {
        match self.hover {
            Hit::Globe => match self.globe.cursor() {
                Cursor::Open => IDC_ARROW,
                Cursor::Pointing => IDC_HAND,
                Cursor::Closed => IDC_SIZEALL,
            },
            Hit::None | Hit::Menu | Hit::Scrollbar => IDC_ARROW,
            _ => IDC_HAND,
        }
    }

    // ---- painting ----

    fn render(&mut self) -> Result<()> {
        unsafe {
            if self.target.is_none() {
                let mut rect = RECT::default();
                GetClientRect(self.hwnd, &mut rect)?;
                let target = self.factory.CreateHwndRenderTarget(
                    &target_properties(self.dpi),
                    &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                        hwnd: self.hwnd,
                        pixelSize: D2D_SIZE_U { width: rect.right as u32, height: rect.bottom as u32 },
                        presentOptions: if self.immediate {
                            D2D1_PRESENT_OPTIONS_IMMEDIATELY
                        } else {
                            D2D1_PRESENT_OPTIONS_NONE
                        },
                    },
                )?;
                self.brush = Some(target.CreateSolidColorBrush(&color(0, 1.0), None)?);
                self.target = Some(target);
            }
            let target: ID2D1RenderTarget = self.target.as_ref().expect("created above").cast()?;
            target.BeginDraw();
            let painted = self.paint(&target);
            let ended = target.EndDraw(None, None);
            if ended.as_ref().is_err_and(|e| e.code() == D2DERR_RECREATE_TARGET) {
                self.target = None;
                self.brush = None;
                self.logo_bitmap = None;
                self.painter.reset();
                // WM_PAINT validated before calling; ask for a frame on the new target.
                self.invalidate();
                return Ok(());
            }
            painted.and(ended)
        }
    }

    fn paint(&mut self, target: &ID2D1RenderTarget) -> Result<()> {
        let brush = self.brush.clone().expect("created with the target");
        let t = self.theme;
        let fonts = self.fonts.clone();
        let c = Canvas { target, brush: &brush, fonts: &fonts };
        unsafe { target.Clear(Some(&color(t.background, 1.0))) };
        self.paint_header(&c);
        self.paint_map(&c, target)?;
        self.paint_sidebar(&c, target)?;
        if self.menu_open {
            self.paint_menu(&c);
        }
        self.paint_focus(&c);
        self.paint_tooltip(&c);
        // The panel's edge (RadioAtlas.qml card border: faint, 1 px).
        c.outline(Rect::new(0.0, 0.0, self.layout.width, self.layout.height), 8.0, t.foreground, 0.12, 1.0);
        Ok(())
    }

    fn hot(&self, hit: Hit) -> bool {
        self.hover == hit || matches!(self.drag, Drag::Press(h) if h == hit)
    }

    fn button(&self, c: &Canvas, r: Rect, hit: Hit, glyph: char, rgb: u32, enabled: bool) {
        let t = &self.theme;
        if enabled && self.hot(hit) {
            c.round(r, 4.0, t.hover_fill(), 1.0);
        }
        c.icon(r, glyph, &c.fonts.icon, rgb, if enabled { 1.0 } else { 0.4 });
    }

    fn paint_header(&self, c: &Canvas) {
        let (l, t) = (&self.layout, &self.theme);
        // Wordmark only (F14): no mark icon, no segmented control. The `<`/`>` pixel arrows
        // flank the mode word and tint with the accent on hover; letters keep the gradient.
        // The dynamic cover-art tint (`theme.accent`) applies to player/selection only.
        let rows = self.logo_rows.len().max(1);
        let cols = self.logo_rows.first().map_or(1, |r| r.len()).max(1);
        let px = if l.title.w > 0.0 { l.title.w / cols as f32 } else { 0.0 };
        let (prev_col, next_col, _) = self.arrow_cols;
        if px > 0.0 {
            for (row, line) in self.logo_rows.iter().enumerate() {
                for (col, cell) in line.bytes().enumerate() {
                    if cell == b'X' {
                        let shade = (col as f64 / (cols - 1) as f64 + row as f64 / (rows - 1) as f64) / 2.0;
                        let r = Rect::new(l.title.x + col as f32 * px, l.title.y + row as f32 * px, px, px);
                        let arrow_hot = (col >= prev_col && col < prev_col + 3 && self.hot(Hit::ModePrev))
                            || (col >= next_col && col < next_col + 3 && self.hot(Hit::ModeNext));
                        let rgb = if arrow_hot { t.accent } else { theme::gradient(t.logo, shade) };
                        c.fill(r, rgb, 1.0);
                    }
                }
            }
        }
        let focused = self.focus == Some(Hit::Search);
        c.round(l.search, 4.0, t.control_fill(), 1.0);
        let (border, alpha) = if focused {
            (t.accent, 1.0)
        } else if self.hot(Hit::Search) {
            (t.foreground, 0.3)
        } else {
            (t.foreground, 0.12)
        };
        c.outline(l.search, 4.0, border, alpha, 1.0);
        self.button(c, l.random, Hit::Random, glyph::SHUFFLE, t.foreground, true);
        c.fill(Rect::new(0.0, l.header.bottom() - 1.0, l.width, 1.0), t.foreground, 0.12);
    }

    fn paint_map(&mut self, c: &Canvas, target: &ID2D1RenderTarget) -> Result<()> {
        let t = self.theme;
        let l = self.layout.clone();
        if l.map.h <= 0.0 {
            return Ok(());
        }
        if self.ui_mode != UiMode::Radio {
            // Stage per mode: live video frames / album cover / podcast image, clipped to the stage.
            c.fill(l.map, t.map_background(), 1.0);
            unsafe {
                target.PushAxisAlignedClip(
                    &d2d(l.map),
                    windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
            }
            let painted = if self.ui_mode == UiMode::Video {
                let frame = self.status.video_frame.clone();
                if let Some(frame) = &frame {
                    self.paint_video_frame(target, l.globe, frame)
                } else if self.logo_shown() {
                    self.paint_logo(target, l.globe)
                } else {
                    c.round(l.globe, 8.0, t.control_fill(), 1.0);
                    c.text(l.globe, "Nada tocando", &c.fonts.body, t.foreground, 0.56, Align::Centre);
                    Ok(())
                }
            } else if self.logo_shown() {
                self.paint_logo(target, l.globe)
            } else {
                c.round(l.globe, 8.0, t.control_fill(), 1.0);
                c.text(l.globe, "Nada tocando", &c.fonts.body, t.foreground, 0.56, Align::Centre);
                Ok(())
            };
            unsafe {
                target.PopAxisAlignedClip();
            }
            painted?;
            c.fill(Rect::new(0.0, l.map.bottom() - 1.0, l.width, 1.0), t.foreground, 0.12);
            return Ok(());
        }
        c.fill(l.map, t.map_background(), 1.0);
        c.push_clip(l.globe);
        unsafe {
            target.SetTransform(&Matrix3x2::translation(l.globe.x, l.globe.y));
        }
        let painted = self.painter.paint(target, &mut self.globe, &t.globe());
        unsafe {
            target.SetTransform(&Matrix3x2::identity());
        }
        c.pop_clip();
        painted?;

        let error = self.atlas.error();
        let (hint, rgb, alpha) = if !error.is_empty() {
            (error.to_owned(), t.urgent, 1.0)
        } else if !self.atlas.active_country().1.is_empty() {
            (format!("{} · clique em outro país para navegar", self.atlas.active_country().1), t.foreground, 0.56)
        } else {
            ("Arraste · roda para zoom · clique num sinal ou país".into(), t.foreground, 0.56)
        };
        c.text(l.hint, &hint, &c.fonts.caption, rgb, alpha, Align::Left);
        c.text(l.count, &self.signal_text(), &c.fonts.caption, t.foreground, 0.56, Align::Right);
        c.fill(Rect::new(0.0, l.map.bottom() - 1.0, l.width, 1.0), t.foreground, 0.12);
        Ok(())
    }

    fn paint_sidebar(&mut self, c: &Canvas, target: &ID2D1RenderTarget) -> Result<()> {
        let t = self.theme;
        let l = self.layout.clone();
        // Tabs with the 2 px marker under the active one (World also covers country/search/random).
        let defs = self.tab_defs();
        let active = self.active_tab().min(defs.len().saturating_sub(1));
        for (i, (label, _)) in defs.iter().enumerate() {
            let Some(r) = l.tabs.get(i).copied() else { continue };
            if self.hot(Hit::Tab(i)) {
                c.round(r.inset(2.0, layout::EDGE), 4.0, t.hover_fill(), 1.0);
            }
            let alpha = if i == active { 1.0 } else { 0.72 };
            c.text(r, label, &c.fonts.caption, t.foreground, alpha, Align::Centre);
        }
        // Without the globe, its catalog error moves beside the tabs.
        let error = self.atlas.error();
        if l.map.h <= 0.0 && !error.is_empty() {
            let x = l.tabs.last().copied().unwrap_or(l.tabs_bar).right() + layout::EDGE;
            let r = Rect::new(x, l.tabs_bar.y, (l.width - layout::EDGE - x).max(0.0), l.tabs_bar.h);
            c.text(r, error, &c.fonts.caption, t.urgent, 1.0, Align::Right);
        }
        let marker = l.tabs[active];
        c.fill(Rect::new(marker.x, l.tabs_bar.bottom() - 2.0, marker.w, 2.0), t.accent, 1.0);
        c.fill(Rect::new(0.0, l.tabs_bar.bottom() - 1.0, l.width, 1.0), t.foreground, 0.12);

        // Filtered searches paginate: near the end of the list, fetch the next page (F13).
        if matches!(self.atlas.mode(), Mode::TrackSearch | Mode::VideoSearch) && self.atlas.has_more() {
            let total_h = self.atlas.display().len() as f32 * layout::ROW;
            if self.scroll + l.list.h >= total_h - layout::ROW * 2.0 {
                let effects = self.atlas.load_more();
                self.run_effects(effects);
            }
        }

        // Station list, only the visible rows.
        let rows = self.atlas.display();
        let playing = self.status.station.as_ref().filter(|_| self.status.running).map_or("", |s| s.uuid.as_str());
        c.push_clip(l.list);
        if rows.is_empty() {
            let (text, format) = if self.atlas.fetching() && self.atlas.error().is_empty() {
                ("CARREGANDO ESTAÇÕES".to_owned(), &c.fonts.caption)
            } else {
                (self.atlas.empty_text(), &c.fonts.body)
            };
            let rgb = if self.atlas.error().is_empty() { t.foreground } else { t.urgent };
            c.text(l.list.inset(layout::EDGE * 2.0, 0.0), &text, format, rgb, 0.56, Align::Centre);
        }
        let first = (self.scroll / layout::ROW) as usize;
        let last = (((self.scroll + l.list.h) / layout::ROW).ceil() as usize).min(rows.len());
        for (i, station) in rows.iter().enumerate().take(last).skip(first) {
            let r = Rect::new(l.list.x, l.list.y + i as f32 * layout::ROW - self.scroll, l.list.w, layout::ROW);
            let is_playing = !playing.is_empty() && station.uuid == playing;
            let keyboard = self.atlas.selected() == Some(i) && self.atlas.keyboard_selection;
            // The sounding lyric line (selection follows playback in Lyrics mode) is highlighted
            // like the playing station: fill + accent bar + bold (F13 S2).
            let lyric_active = self.atlas.mode() == Mode::Lyrics && self.atlas.selected() == Some(i);
            let hovered = matches!(self.hover, Hit::Row(h) | Hit::RowFavorite(h) if h == i);
            if is_playing || lyric_active {
                c.fill(r, t.selected_fill(), 1.0);
            } else if hovered {
                c.fill(r, t.hover_fill(), 1.0);
            }
            if is_playing || keyboard || lyric_active {
                c.fill(Rect::new(r.x, r.y, 2.0, r.h), t.accent, 1.0);
            }
            if keyboard && !is_playing && !hovered {
                c.outline(r, 0.0, t.accent, 1.0, 1.0);
            }
            c.fill(Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0), t.foreground, 0.12);
            let star = Rect::new(
                r.right() - layout::EDGE - layout::CONTROL,
                r.y + (r.h - layout::CONTROL) / 2.0,
                layout::CONTROL,
                layout::CONTROL,
            );
            let lyrics_mode = self.atlas.mode() == Mode::Lyrics;
            let text_w = if lyrics_mode {
                r.right() - layout::EDGE - (r.x + layout::EDGE)
            } else {
                star.x - layout::XS - (r.x + layout::EDGE)
            };
            let name_format = if is_playing || lyric_active { &c.fonts.body_bold } else { &c.fonts.body };
            c.text(
                Rect::new(r.x + layout::EDGE, r.y + 10.0, text_w, 18.0),
                &station.name,
                name_format,
                t.foreground,
                1.0,
                Align::Left,
            );
            let details = model::station_details(station, Some(2));
            c.text(
                Rect::new(r.x + layout::EDGE, r.bottom() - 9.0 - 16.0, text_w, 16.0),
                &details,
                &c.fonts.caption,
                t.foreground,
                0.56,
                Align::Left,
            );
            if !lyrics_mode {
                let favorite = self.atlas.is_favorite(&station.uuid);
                if self.hot(Hit::RowFavorite(i)) {
                    c.round(star, 4.0, t.hover_fill(), 1.0);
                }
                let (glyph, rgb, alpha) =
                    if favorite { (glyph::STAR_FILLED, t.favorite, 1.0) } else { (glyph::STAR, t.foreground, 0.72) };
                c.icon(star, glyph, &c.fonts.icon_small, rgb, alpha);
            }
        }
        if let Some((_, thumb)) = self.scrollbar() {
            let hot = self.hover == Hit::Scrollbar || matches!(self.drag, Drag::Scroll { .. });
            c.round(thumb, 3.0, t.foreground, if hot { 0.45 } else { 0.25 });
        }
        c.pop_clip();

        self.paint_player(c, target)
    }

    fn logo_shown(&self) -> bool {
        self.status.running && !self.status.stopped && self.logo.is_some()
    }

    /// Left edge of the player's text: after the logo, or in its place when there is none.
    fn player_text_x(&self) -> f32 {
        if self.logo_shown() {
            self.layout.now_playing.x
        } else {
            self.layout.logo.x
        }
    }

    fn paint_player(&mut self, c: &Canvas, target: &ID2D1RenderTarget) -> Result<()> {
        let t = self.theme;
        let l = self.layout.clone();
        c.fill(l.player, t.foreground, 0.04);
        c.fill(Rect::new(l.player.x, l.player.y, l.player.w, 1.0), t.foreground, 0.2);
        if self.logo_shown() {
            self.paint_logo(target, l.logo)?;
        }
        let s = &self.status;
        let station = s.station.as_ref().filter(|_| s.running);
        let name_x = self.player_text_x();
        let name_rect = Rect::new(name_x, l.now_playing.y, l.now_playing.right() - name_x, l.now_playing.h);
        let name = match station {
            Some(station) if station.name.is_empty() => "Estação desconhecida",
            Some(station) => station.name.as_str(),
            None => "Nada tocando",
        };
        c.text(name_rect, name, &c.fonts.body_bold, t.foreground, 1.0, Align::Left);
        if self.track_visible() {
            let track = Rect { x: name_x, w: l.track.right() - name_x, ..l.track };
            c.text(track, &self.track().0, &c.fonts.small, t.foreground, 1.0, Align::Left);
        }
        let (status, urgent) = if !self.player_error.is_empty() {
            (self.player_error.clone(), true)
        } else if s.running && !s.error.is_empty() {
            (format!("{}. Toque para tentar de novo, ou Próxima.", s.error), true)
        } else if !s.running {
            ("Escolha um sinal para começar".into(), false)
        } else {
            let state = if s.stopped {
                "Parado"
            } else if s.paused {
                "Pausado"
            } else if s.duration_secs.is_some() {
                "Tocando"
            } else {
                "Ao vivo"
            };
            let queue = if s.count > 1 {
                let word = match station.map(|st| model::slot_kind(&st.uuid)) {
                    Some(kind) if kind != model::KIND_RADIO => "faixas",
                    _ => "estações",
                };
                format!(" · {} {word} na fila", s.count)
            } else {
                String::new()
            };
            let source = if s.source_label.is_empty() { String::new() } else { format!(" · {}", s.source_label) };
            (format!("{state}{queue}{source}"), false)
        };
        let status_rect = Rect { x: name_x, w: l.status.right() - name_x, ..l.status };
        let (rgb, alpha) = if urgent { (t.urgent, 1.0) } else { (t.foreground, 0.56) };
        let status = if urgent && !self.err_expanded { format!("{status} (toque p/ detalhe)") } else { status };
        c.text(status_rect, &status, &c.fonts.caption, rgb, alpha, Align::Left);
        if urgent && self.err_expanded {
            self.paint_error_detail(c, &l);
        }
        if let Some(station) = station.filter(|s| !s.uuid.is_empty()) {
            let favorite = self.atlas.is_favorite(&station.uuid);
            let (glyph, rgb) = if favorite { (glyph::STAR_FILLED, t.favorite) } else { (glyph::STAR, t.foreground) };
            self.button(c, l.playing_favorite, Hit::PlayingFavorite, glyph, rgb, true);
        }
        let playing = s.running && !s.paused && !s.stopped && s.error.is_empty();
        self.button(c, l.previous, Hit::Previous, glyph::PREVIOUS, t.foreground, true);
        self.button(c, l.play, Hit::PlayPause, if playing { glyph::PAUSE } else { glyph::PLAY }, t.foreground, true);
        self.button(c, l.next, Hit::Next, glyph::NEXT, t.foreground, true);
        self.button(c, l.stop, Hit::Stop, glyph::STOP, t.foreground, true);
        self.button(c, l.mute, Hit::Mute, if s.muted { glyph::MUTE } else { glyph::VOLUME }, t.foreground, true);
        self.button(c, l.output, Hit::Output, glyph::SPEAKERS, t.foreground, true);

        // Volume slider; the value floats above the knob while it is hot.
        let sl = l.slider;
        let (cx, cy) = (sl.x + layout::KNOB / 2.0 + (sl.w - layout::KNOB) * self.volume as f32 / 100.0, sl.centre().1);
        c.round(Rect::new(sl.x + layout::KNOB / 2.0, cy - 2.0, sl.w - layout::KNOB, 4.0), 2.0, t.foreground, 0.2);
        let level = if s.muted { 0.35 } else { 1.0 };
        c.round(
            Rect::new(sl.x + layout::KNOB / 2.0, cy - 2.0, cx - sl.x - layout::KNOB / 2.0, 4.0),
            2.0,
            t.accent,
            level,
        );
        c.circle(cx, cy, layout::KNOB / 2.0, t.foreground, 1.0);
        if self.hot(Hit::Slider) || self.hot(Hit::Mute) || self.drag == Drag::Slider {
            let label = Rect::new(cx - 22.0, sl.y - 20.0, 44.0, 18.0);
            c.round(label, 4.0, mix(t.background, t.foreground, 0.12), 1.0);
            c.text(label, &format!("{}%", self.volume), &c.fonts.caption, t.foreground, 1.0, Align::Centre);
        }
        if let Some(dur) = s.duration_secs.filter(|d| *d > 0) {
            let r = self.seek_rect();
            c.fill(r, t.foreground, 0.15);
            c.fill(
                Rect::new(r.x, r.y, r.w * (s.position_secs as f32 / dur as f32).clamp(0.0, 1.0), r.h),
                t.accent,
                1.0,
            );
        }
        Ok(())
    }

    /// Expanded error overlay above the player: full message + technical detail, wrapped.
    fn paint_error_detail(&self, c: &Canvas, l: &Layout) {
        let t = &self.theme;
        let title = if !self.player_error.is_empty() { self.player_error.clone() } else { self.status.error.clone() };
        let width = l.player.w - 2.0 * layout::MD - 16.0;
        let mut lines = self.wrap_lines(&title, width);
        if !self.status.error_detail.is_empty() {
            lines.extend(self.wrap_lines(&self.status.error_detail, width));
        }
        lines.push("Diagnóstico completo no menu da bandeja: Copiar diagnóstico".into());
        let line_h = 15.0;
        let h = lines.len() as f32 * line_h + 14.0;
        let r = Rect::new(l.player.x + layout::MD, (l.player.y - h - 6.0).max(4.0), l.player.w - 2.0 * layout::MD, h);
        c.round(r, 6.0, mix(t.background, t.foreground, 0.12), 1.0);
        c.outline(r, 6.0, t.urgent, 0.6, 1.0);
        for (i, line) in lines.iter().enumerate() {
            let lr = Rect::new(r.x + 8.0, r.y + 7.0 + i as f32 * line_h, r.w - 16.0, line_h);
            let (rgb, a) = if i == 0 { (t.urgent, 1.0) } else { (t.foreground, 0.9) };
            c.text(lr, line, &c.fonts.caption, rgb, a, Align::Left);
        }
    }

    fn wrap_lines(&self, text: &str, width: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut cur = String::new();
        for word in text.split_whitespace() {
            let trial = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if self.fonts.measure(&trial, &self.fonts.caption) > width && !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
                cur = word.to_string();
            } else {
                cur = trial;
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        lines
    }

    /// Video stage (F13): latest decoded frame as a bitmap, aspect-fill cropped into the stage.
    fn paint_video_frame(
        &mut self,
        target: &ID2D1RenderTarget,
        dest: Rect,
        frame: &std::sync::Arc<taskbar_radio_atlas_bsk::player::VideoFrame>,
    ) -> Result<()> {
        let key = std::sync::Arc::as_ptr(frame) as usize;
        if self.video_frame_key != key || self.video_bitmap.is_none() {
            self.video_bitmap = Some(unsafe {
                target.CreateBitmap(
                    D2D_SIZE_U { width: frame.width, height: frame.height },
                    Some(frame.bgra.as_ptr().cast()),
                    frame.width * 4,
                    &D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    },
                )
            }?);
            self.video_frame_key = key;
        }
        let (fw, fh) = (frame.width as f32, frame.height as f32);
        let scale = (dest.w / fw).max(dest.h / fh);
        let (sw, sh) = (dest.w / scale, dest.h / scale);
        let src = Rect::new((fw - sw) / 2.0, (fh - sh) / 2.0, sw, sh);
        unsafe {
            target.DrawBitmap(
                self.video_bitmap.as_ref().expect("created above"),
                Some(&d2d(dest)),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&d2d(src)),
            );
        }
        Ok(())
    }

    fn paint_logo(&mut self, target: &ID2D1RenderTarget, r: Rect) -> Result<()> {
        let Some((_, logo)) = &self.logo else { return Ok(()) };
        unsafe {
            if self.logo_bitmap.is_none() {
                self.logo_bitmap = Some(target.CreateBitmap(
                    D2D_SIZE_U { width: logo.width, height: logo.height },
                    Some(logo.pixels.as_ptr().cast()),
                    logo.width * 4,
                    &D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    },
                )?);
            }
            // Fit inside the rect on BOTH axes (width-only scaling overflowed square covers).
            let scale = (r.w / logo.width.max(1) as f32).min(r.h / logo.height.max(1) as f32);
            let (w, h) = (logo.width as f32 * scale, logo.height as f32 * scale);
            let dest = Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h);
            target.DrawBitmap(
                self.logo_bitmap.as_ref().expect("created above"),
                Some(&d2d(dest)),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        Ok(())
    }

    fn paint_menu(&self, c: &Canvas) {
        let t = &self.theme;
        let (menu, list) = self.menu_layout();
        c.round(menu, 6.0, mix(t.background, t.foreground, 0.04), 1.0);
        c.outline(menu, 6.0, t.foreground, 0.12, 1.0);
        let title = Rect::new(list.x, menu.y + layout::MD, list.w, layout::CAPTION);
        c.text(title, "SAÍDA DE ÁUDIO", &c.fonts.caption_bold, t.foreground, 0.56, Align::Left);
        c.push_clip(list);
        let labels = std::iter::once("Padrão do sistema").chain(self.outputs.iter().map(|o| o.label.as_str()));
        for (i, label) in labels.enumerate() {
            let r = Rect::new(
                list.x,
                list.y + i as f32 * layout::OUTPUT_ROW - self.menu_scroll,
                list.w,
                layout::OUTPUT_ROW,
            );
            let id = if i == 0 { "" } else { self.outputs[i - 1].id.as_str() };
            let selected = id == self.status.output;
            if selected {
                c.round(r, 4.0, t.selected_fill(), 1.0);
            } else if self.hot(Hit::OutputRow(i)) {
                c.round(r, 4.0, t.hover_fill(), 1.0);
            }
            if self.focus == Some(Hit::OutputRow(i)) {
                c.outline(r, 4.0, t.accent, 1.0, 1.0);
            }
            c.text(r.inset(layout::MD, 0.0), label, &c.fonts.body, t.foreground, 1.0, Align::Left);
        }
        c.pop_clip();
        if self.outputs_loaded && self.outputs.is_empty() {
            let text = if self.outputs_error.is_empty() {
                "Nenhuma outra saída de áudio encontrada"
            } else {
                &self.outputs_error
            };
            let r = Rect::new(list.x, list.y + layout::OUTPUT_ROW, list.w, layout::OUTPUT_ROW);
            c.text(r.inset(layout::MD, 0.0), text, &c.fonts.caption, t.foreground, 0.56, Align::Left);
        }
    }

    fn focus_rect(&self, hit: Hit) -> Option<Rect> {
        let l = &self.layout;
        Some(match hit {
            Hit::Random => l.random,
            Hit::Tab(i) => l.tabs.get(i).copied().map(|r| r.inset(2.0, layout::EDGE))?,
            Hit::ModePrev => l.mode_arrows.first().copied().map(|r| r.inset(2.0, 2.0))?,
            Hit::ModeNext => l.mode_arrows.get(1).copied().map(|r| r.inset(2.0, 2.0))?,
            Hit::PlayingFavorite => l.playing_favorite,
            Hit::Previous => l.previous,
            Hit::PlayPause => l.play,
            Hit::Next => l.next,
            Hit::Stop => l.stop,
            Hit::Mute => l.mute,
            Hit::Slider => l.slider,
            Hit::Output => l.output,
            _ => return None,
        })
    }

    fn paint_focus(&self, c: &Canvas) {
        if !self.focus_visible {
            return;
        }
        if let Some(r) = self.focus.and_then(|h| self.focus_rect(h)) {
            c.outline(r, 4.0, self.theme.accent, 1.0, 1.5);
        }
    }

    fn paint_tooltip(&self, c: &Canvas) {
        let show = self.tooltip || (self.copied && self.hover == Hit::Track);
        let Some(text) = self.tooltip_text(self.hover).filter(|_| show) else { return };
        let t = &self.theme;
        let w = (c.fonts.measure(&text, &c.fonts.caption) + 16.0).min(320.0);
        let (mx, my) = self.mouse;
        let x = (mx + 12.0).min(self.layout.width - w - 4.0).max(4.0);
        let mut y = my + 20.0;
        if y + 24.0 > self.layout.height - 4.0 {
            y = my - 28.0;
        }
        let r = Rect::new(x, y, w, 24.0);
        c.round(r, 4.0, mix(t.background, t.foreground, 0.1), 1.0);
        c.outline(r, 4.0, t.foreground, 0.15, 1.0);
        c.text(r.inset(8.0, 0.0), &text, &c.fonts.caption, t.foreground, 1.0, Align::Left);
    }
}

unsafe fn copy_to_clipboard(hwnd: HWND, text: &str) -> Result<()> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    OpenClipboard(hwnd)?;
    let result = (|| {
        EmptyClipboard()?;
        let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
        let pointer = GlobalLock(memory) as *mut u16;
        if pointer.is_null() {
            return Err(windows::core::Error::from_win32());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer, wide.len());
        let _ = GlobalUnlock(memory);
        // The clipboard owns the memory once this succeeds.
        SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(memory.0))?;
        Ok(())
    })();
    let _ = CloseClipboard();
    result
}

fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff))
}

fn point(app: &App, lparam: LPARAM) -> (f32, f32) {
    let scale = 96.0 / app.dpi;
    ((lparam.0 as u16 as i16) as f32 * scale, ((lparam.0 >> 16) as u16 as i16) as f32 * scale)
}

unsafe extern "system" fn edit_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let original: WNDPROC = std::mem::transmute(EDIT_PROC.get());
    match message {
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wparam.0 as u16);
            if matches!(vk, VK_ESCAPE | VK_RETURN | VK_TAB) {
                with_app(|app| app.edit_key(vk));
                flush();
                return LRESULT(0);
            }
        }
        // Swallow the characters of the keys handled above (the EDIT would beep).
        WM_CHAR if matches!(wparam.0 as u32, 0x1b | 0x0d | 0x09) => return LRESULT(0),
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = message == WM_SETFOCUS;
            with_app(|app| {
                if focused {
                    app.focus = Some(Hit::Search);
                    app.focus_visible = false;
                } else if app.focus == Some(Hit::Search) {
                    app.focus = None;
                }
                app.invalidate();
            });
        }
        _ => {}
    }
    CallWindowProcW(original, hwnd, message, wparam, lparam)
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            // Moving to another monitor: keep the panel anchored to the widget at the new DPI.
            with_app(|app| {
                app.dpi = (wparam.0 & 0xffff) as f32;
                if let Some(target) = &app.target {
                    target.SetDpi(app.dpi, app.dpi);
                }
                app.globe.set_drag_threshold(GetSystemMetrics(SM_CXDRAG) as f64 * 96.0 / app.dpi as f64);
            });
            let r = panel_rect();
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            with_app(|app| app.relayout());
            flush();
            return LRESULT(0);
        }
        _ => {}
    }
    let handled = APP.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else { return None };
        let app = borrow.as_mut()?;
        let now = Instant::now();
        let mut repaint = false;
        match message {
            WM_PAINT => {
                // Validate first: render() may invalidate again (lost device) and that must stick.
                let _ = ValidateRect(hwnd, None);
                let animating = app.globe.tick(now);
                if let Err(e) = app.render() {
                    eprintln!("paint: {e}");
                }
                // Present waits for vsync, so a self-invalidating paint runs at the display rate.
                repaint = animating || app.globe.animating();
            }
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_SIZE => {
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                if rect.right == 0 || rect.bottom == 0 {
                    app.globe.hidden();
                } else {
                    if let Some(target) = &app.target {
                        let _ = target.Resize(&D2D_SIZE_U { width: rect.right as u32, height: rect.bottom as u32 });
                    }
                    app.relayout();
                }
            }
            // The panel closes when it loses activation (a click elsewhere), except right after
            // opening, when the taskbar may briefly take the foreground back from the click.
            WM_ACTIVATE if (wparam.0 & 0xffff) as u32 == WA_INACTIVE => {
                if app.opened && app.opened_at.elapsed() < OPEN_GRACE && to_taskbar(HWND(lparam.0 as _)) {
                    SetTimer(hwnd, TIMER_FOREGROUND, 60, None);
                } else if app.opened {
                    app.flush_volume();
                    app.hide_window();
                    app.closed_at = Some(Instant::now());
                }
                return Some(LRESULT(0));
            }
            WM_SETCURSOR if (lparam.0 & 0xffff) as u32 == HTCLIENT => {
                let _ = SetCursor(LoadCursorW(None, app.cursor()).unwrap_or_default());
                return Some(LRESULT(1));
            }
            WM_STATUS => app.on_status(),
            WM_CLOSE => {
                // Alt+F4 hides like Escape; quitting goes through quit().
                app.flush_volume();
                app.hide_window();
            }
            WM_DONE => app.drain(),
            WM_TIMER => match wparam.0 {
                TIMER_SEARCH => {
                    let _ = KillTimer(hwnd, TIMER_SEARCH);
                    // Leaving search (tabs, random, a country) cancels the pending debounce.
                    if matches!(app.atlas.mode(), Mode::Search | Mode::TrackSearch | Mode::SubsonicSearch) {
                        let text = app.edit_text();
                        let effects = app.atlas.search(&text);
                        app.run_effects(effects);
                    }
                }
                TIMER_EXPAND => app.expand(),
                TIMER_VOLUME => app.flush_volume(),
                TIMER_TOOLTIP => {
                    let _ = KillTimer(hwnd, TIMER_TOOLTIP);
                    app.tooltip = app.drag == Drag::None;
                    app.invalidate();
                }
                TIMER_COPIED => {
                    let _ = KillTimer(hwnd, TIMER_COPIED);
                    app.copied = false;
                    app.invalidate();
                }
                TIMER_COUNTRY => app.check_country_cache(),
                TIMER_FOREGROUND => {
                    let _ = KillTimer(hwnd, TIMER_FOREGROUND);
                    // Already back in front (keep the focused control), or another app took
                    // the foreground since the taskbar did.
                    let foreground = GetForegroundWindow();
                    if app.opened && foreground != hwnd {
                        if to_taskbar(foreground) {
                            app.deferred.push(Deferred::Show(None));
                        } else {
                            app.flush_volume();
                            app.hide_window();
                            app.closed_at = Some(Instant::now());
                        }
                    }
                }
                _ => {}
            },
            WM_COMMAND if (wparam.0 >> 16) as u32 == EN_CHANGE => app.edit_changed(),
            WM_CTLCOLOREDIT => {
                let dc = HDC(wparam.0 as _);
                SetTextColor(dc, colorref(app.theme.foreground));
                SetBkColor(dc, colorref(app.theme.control_fill()));
                return Some(LRESULT(app.edit_brush.0 as isize));
            }
            WM_SETTINGCHANGE => {
                app.apply_theme();
            }
            WM_ACTIVATE if (wparam.0 & 0xffff) as u32 != WA_INACTIVE => {
                if app.focus == Some(Hit::Search) {
                    app.deferred.push(Deferred::Focus(app.edit));
                }
            }
            WM_KEYDOWN => {
                if !app.key(VIRTUAL_KEY(wparam.0 as u16)) {
                    return None;
                }
            }
            WM_CHAR => {
                if let Some(c) = char::from_u32(wparam.0 as u32).filter(|c| !c.is_control() && *c != ' ') {
                    app.char(c);
                }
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
                let (x, y) = point(app, lparam);
                app.mouse_move(x, y);
            }
            WM_MOUSELEAVE => {
                app.tracking = false;
                if app.drag == Drag::None {
                    app.globe.pointer_leave();
                    app.hover = Hit::None;
                    app.tooltip = false;
                    app.mouse = (-1.0, -1.0);
                    app.invalidate();
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = point(app, lparam);
                app.button_down(x, y);
            }
            WM_LBUTTONUP => {
                let (x, y) = point(app, lparam);
                app.button_up(x, y);
            }
            WM_RBUTTONUP => {
                let (x, y) = point(app, lparam);
                if app.hit(x, y) == Hit::Slider {
                    app.player.toggle_mute();
                }
            }
            WM_CAPTURECHANGED => {
                if app.drag == Drag::Globe {
                    app.globe.pointer_cancel();
                }
                if app.drag == Drag::Slider {
                    app.flush_volume();
                }
                app.drag = Drag::None;
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT { x: (lparam.0 as u16 as i16) as i32, y: ((lparam.0 >> 16) as u16 as i16) as i32 };
                let _ = ScreenToClient(hwnd, &mut p);
                let scale = 96.0 / app.dpi;
                let delta = ((wparam.0 >> 16) as u16 as i16) as f64;
                app.wheel(p.x as f32 * scale, p.y as f32 * scale, delta);
            }
            _ => return None,
        }
        if repaint {
            app.invalidate();
        }
        Some(LRESULT(0))
    });
    flush();
    handled.unwrap_or_else(|| DefWindowProcW(hwnd, message, wparam, lparam))
}
