//! The taskbar side (BarWidget.qml): a hidden controller window plus a layered child of the
//! taskbar showing a globe and the playing station, or a tray icon when the widget cannot be
//! used. Ported from taskbar-system-bsk (MIT), including its placement next to other widgets.
//!
//! Left click opens or closes the window, middle click tunes randomly, right click stops or
//! resumes, the wheel changes the volume. Shift+right click (or the tray's right click) opens
//! the menu.

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{w, HSTRING, PCSTR, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{bar, diag, settings, window};
use taskbar_radio_atlas_bsk::state::StateStore;
use taskbar_radio_atlas_bsk::ui::theme::Theme;

pub const CONTROLLER_CLASS: PCWSTR = w!("TaskbarRadioAtlasBskController");
const WIDGET_CLASS: PCWSTR = w!("TaskbarRadioAtlasBskWidget");
/// The player changed: redraw.
const WM_BAR_UPDATE: u32 = WM_APP + 10;
/// Another launch asked to open the window.
pub const WM_BAR_OPEN: u32 = WM_APP + 11;
const WM_BAR_MENU: u32 = WM_APP + 12;
const WM_TRAY: u32 = WM_APP + 13;
const TIMER_PLACE: usize = 1;
/// Equalizer frames while sound plays (~8 per second; stopped otherwise).
const TIMER_ANIMATE: usize = 2;
const ANIMATE_MS: u32 = 125;
const TRAY_ID: u32 = 1;

const CMD_OPEN: usize = 1;
const CMD_RANDOM: usize = 2;
const CMD_STOP_RESUME: usize = 3;
const CMD_WIDGET: usize = 4;
const CMD_TRAY: usize = 5;
const CMD_AUTOSTART: usize = 6;
const CMD_COPY: usize = 7;
const CMD_EXIT: usize = 8;
const CMD_RECONNECT: usize = 9;
const CMD_RECORD: usize = 10;
const CMD_SLEEP: usize = 11;
const CMD_HOMEPAGE: usize = 12;
const CMD_LYRICS: usize = 13;
const CMD_MIXES: usize = 14;
const CMD_EQ_FLAT: usize = 15;
const CMD_EQ_BASS: usize = 16;
const CMD_EQ_VOCAL: usize = 17;
const CMD_PODCASTS: usize = 18;
const CMD_LOCAL: usize = 19;
const CMD_SUBSONIC: usize = 20;

static CONTROLLER: AtomicIsize = AtomicIsize::new(0);

#[derive(Default)]
struct Bar {
    controller: HWND,
    widget: HWND,
    tooltip: HWND,
    tooltip_text: Vec<u16>,
    taskbar_created: u32,
    size: (i32, i32),
    dpi: u32,
    failed_widget: bool,
    /// Equalizer animation frame.
    frame: u32,
    animating: bool,
    tray: bool,
    /// Neighbouring widgets' processes whose moves we follow, with their hooks.
    watched: Vec<(u32, HWINEVENTHOOK)>,
}

thread_local! {
    static BAR: RefCell<Bar> = RefCell::new(Bar::default());
}

// Never hold the borrow across a Win32 call that can dispatch messages to our windows.
fn with<R>(f: impl FnOnce(&mut Bar) -> R) -> R {
    BAR.with(|b| f(&mut b.borrow_mut()))
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as _)
}

/// Asks the bar to redraw after a player change. Safe from any thread.
pub fn refresh() {
    let controller = CONTROLLER.load(Ordering::Relaxed);
    if controller != 0 {
        unsafe {
            let _ = PostMessageW(hwnd(controller), WM_BAR_UPDATE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Creates the controller and the widget (or tray icon) on the UI thread.
pub unsafe fn start() -> windows::core::Result<()> {
    let instance = GetModuleHandleW(None)?;
    let icc = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_WIN95_CLASSES };
    let _ = InitCommonControlsEx(&icc);
    for (class, proc_) in [(CONTROLLER_CLASS, controller_proc as WndProc), (WIDGET_CLASS, widget_proc)] {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
    }
    let controller = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        CONTROLLER_CLASS,
        CONTROLLER_CLASS,
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        instance,
        None,
    )?;
    CONTROLLER.store(controller.0 as isize, Ordering::Relaxed);
    with(|b| {
        b.controller = controller;
        b.taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
    });
    ensure_surface();
    redraw();
    SetTimer(controller, TIMER_PLACE, 1000, None);
    Ok(())
}

type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// Posts a close to the running instance's controller (`--quit`).
pub fn quit_running() -> bool {
    unsafe {
        match FindWindowW(CONTROLLER_CLASS, None) {
            Ok(controller) if !controller.is_invalid() => {
                PostMessageW(controller, WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
            }
            _ => false,
        }
    }
}

/// Asks the running instance to open its window (a second launch).
pub fn open_running() -> bool {
    unsafe {
        match FindWindowW(CONTROLLER_CLASS, None) {
            Ok(controller) if !controller.is_invalid() => {
                // Let the running instance take the foreground.
                let mut pid = 0;
                GetWindowThreadProcessId(controller, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                PostMessageW(controller, WM_BAR_OPEN, WPARAM(0), LPARAM(0)).is_ok()
            }
            _ => false,
        }
    }
}

unsafe fn find_taskbar() -> HWND {
    FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default()
}

unsafe fn taskbar_rect(taskbar: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    (!taskbar.is_invalid() && GetWindowRect(taskbar, &mut rect).is_ok()).then_some(rect)
}

fn horizontal(rect: &RECT) -> bool {
    rect.right.saturating_sub(rect.left) > rect.bottom.saturating_sub(rect.top)
}

unsafe fn drop_widget() {
    let (widget, tip, hooks) = with(|b| {
        let result = (b.widget, b.tooltip, std::mem::take(&mut b.watched));
        b.widget = HWND::default();
        b.tooltip = HWND::default();
        b.size = (0, 0);
        result
    });
    // Neighbours only matter while the widget exists.
    for (_, hook) in hooks {
        let _ = UnhookWinEvent(hook);
    }
    if !tip.is_invalid() {
        let _ = DestroyWindow(tip);
    }
    if !widget.is_invalid() && IsWindow(widget).as_bool() {
        let _ = DestroyWindow(widget);
    }
}

/// Creates the widget when it should exist and does not; returns true when the surface
/// changed and needs a redraw.
unsafe fn ensure_surface() -> bool {
    let taskbar = find_taskbar();
    let usable =
        settings::widget_mode() && taskbar_rect(taskbar).as_ref().is_some_and(horizontal) && !with(|b| b.failed_widget);
    let widget = with(|b| b.widget);
    if !usable {
        if !widget.is_invalid() {
            drop_widget();
        }
        return !with(|b| b.tray);
    }
    if !widget.is_invalid() && IsWindow(widget).as_bool() {
        return false;
    }
    drop_widget();
    let created = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        WIDGET_CLASS,
        None,
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        1,
        1,
        taskbar,
        None,
        GetModuleHandleW(None).unwrap_or_default(),
        None,
    );
    let Ok(widget) = created else {
        with(|b| b.failed_widget = true);
        diag::event("ui", "Widget indisponível; usando a bandeja.");
        return true;
    };
    let controller = with(|b| b.controller);
    let tooltip = create_tooltip(controller, widget);
    with(|b| {
        b.widget = widget;
        b.tooltip = tooltip;
    });
    remove_tray();
    true
}

unsafe fn create_tooltip(owner: HWND, widget: HWND) -> HWND {
    let Ok(tip) = CreateWindowExW(
        WS_EX_TOPMOST,
        w!("tooltips_class32"),
        None,
        WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP),
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        owner,
        None,
        GetModuleHandleW(None).unwrap_or_default(),
        None,
    ) else {
        return HWND::default();
    };
    let info = tool_info(widget, owner, std::ptr::null_mut());
    SendMessageW(tip, TTM_ADDTOOLW, WPARAM(0), LPARAM(&info as *const _ as isize));
    SendMessageW(tip, TTM_SETMAXTIPWIDTH, WPARAM(0), LPARAM(600));
    tip
}

unsafe fn tool_info(widget: HWND, owner: HWND, text: *mut u16) -> TTTOOLINFOW {
    TTTOOLINFOW {
        cbSize: size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_IDISHWND | TTF_SUBCLASS,
        hwnd: owner,
        uId: widget.0 as usize,
        lpszText: windows::core::PWSTR(text),
        ..Default::default()
    }
}

/// Icon colour (the accent while sound plays) and text colour for the taskbar's theme.
fn colors(state: &bar::State) -> (u32, u32) {
    let light = settings::light_taskbar();
    let text = if light { 0x1b1b1b } else { 0xffffff };
    let icon = if state.active() { Theme::new(light).accent } else { text };
    (icon, text)
}

unsafe fn redraw() {
    let state = window::bar_state().unwrap_or_default();
    let (widget, controller) = with(|b| (b.widget, b.controller));
    if widget.is_invalid() || !IsWindow(widget).as_bool() {
        set_animating(controller, false);
        update_tray(controller, &state);
        return;
    }
    let taskbar = find_taskbar();
    let Some(rect) = taskbar_rect(taskbar) else { return };
    let dpi = GetDpiForWindow(taskbar).max(96);
    let frame = with(|b| b.frame);
    let size = bar::draw(widget, &state, frame, dpi, rect.bottom - rect.top, colors(&state));
    if size.0 == 0 {
        with(|b| b.failed_widget = true);
        diag::event("ui", "Não foi possível desenhar o widget; usando a bandeja.");
        drop_widget();
        update_tray(controller, &state);
        return;
    }
    let (tip, text) = with(|b| {
        b.size = size;
        b.dpi = dpi;
        b.tooltip_text = bar::tooltip(&state).encode_utf16().chain(std::iter::once(0)).collect();
        (b.tooltip, b.tooltip_text.as_mut_ptr())
    });
    if !tip.is_invalid() {
        let info = tool_info(widget, controller, text);
        SendMessageW(tip, TTM_UPDATETIPTEXTW, WPARAM(0), LPARAM(&info as *const _ as isize));
    }
    set_animating(controller, state.sounding());
    place();
}

unsafe fn set_animating(controller: HWND, on: bool) {
    if with(|b| std::mem::replace(&mut b.animating, on)) == on {
        return;
    }
    if on {
        SetTimer(controller, TIMER_ANIMATE, ANIMATE_MS, None);
    } else {
        let _ = KillTimer(controller, TIMER_ANIMATE);
    }
}

/// Next equalizer frame: only the bitmap changes, so no placement or tooltip work.
unsafe fn animate() {
    let state = window::bar_state().unwrap_or_default();
    let (widget, size, dpi) = with(|b| {
        b.frame = b.frame.wrapping_add(1);
        (b.widget, b.size, b.dpi)
    });
    if !state.sounding() || widget.is_invalid() {
        redraw();
        return;
    }
    if bar::draw(widget, &state, with(|b| b.frame), dpi, size.1, colors(&state)) != size {
        redraw();
    }
}

unsafe fn place() {
    let (widget, (width, height), dpi) = with(|b| (b.widget, b.size, b.dpi));
    if widget.is_invalid() || !IsWindow(widget).as_bool() {
        return;
    }
    let taskbar = find_taskbar();
    let Some(rect) = taskbar_rect(taskbar) else { return };
    if height != (rect.bottom - rect.top).clamp(1, 512) || dpi != GetDpiForWindow(taskbar).max(96) {
        redraw();
        return;
    }
    let mut notify_rect = RECT::default();
    let notify = FindWindowExW(taskbar, None, w!("TrayNotifyWnd"), None).unwrap_or_default();
    let right = if !notify.is_invalid()
        && GetWindowRect(notify, &mut notify_rect).is_ok()
        && notify_rect.right > notify_rect.left
    {
        notify_rect.left
    } else {
        rect.right
    };
    let children = taskbar_children(taskbar);
    // The taskbar's own XAML host is a full-width child; real widgets are small.
    let others = foreign_widgets(&children, widget, (rect.right - rect.left) / 3);
    follow_neighbours(&children, widget);
    let margin = 4 * dpi as i32 / 96;
    let right = ordered_right(right, OWN_RANK, &others, width + margin);
    if right - rect.left - width - margin < 0 {
        // No free span left of the other widgets: drawing anyway would cover one of them.
        with(|b| b.failed_widget = true);
        diag::event("ui", "Sem espaço na barra de tarefas; usando a bandeja.");
        drop_widget();
        redraw();
        return;
    }
    let x = right - rect.left - width - margin;
    let mut current = RECT::default();
    let _ = GetWindowRect(widget, &mut current);
    if current.left - rect.left != x
        || current.top != rect.top
        || current.right - current.left != width
        || current.bottom - current.top != height
        || !above_content(&children, widget)
        || !IsWindowVisible(widget).as_bool()
    {
        let _ = SetWindowPos(widget, HWND_TOP, x, 0, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Taskbar children in z-order. EnumChildWindows snapshots the list before calling back, so a
/// sibling raising itself mid-walk cannot make us skip it.
unsafe fn taskbar_children(taskbar: HWND) -> Vec<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        (*(list.0 as *mut Vec<HWND>)).push(hwnd);
        TRUE
    }
    let mut list: Vec<HWND> = Vec::new();
    if !taskbar.is_invalid() {
        let _ = EnumChildWindows(taskbar, Some(collect), LPARAM(&mut list as *mut Vec<HWND> as isize));
    }
    list.retain(|&h| GetParent(h).ok() == Some(taskbar));
    list
}

/// True when we sit above the taskbar's XAML content. Other widgets may stay above us: forcing
/// HWND_TOP every tick would fight them for the first slot forever.
unsafe fn above_content(children: &[HWND], own: HWND) -> bool {
    let bridge: Vec<u16> = "Windows.UI.Composition.DesktopWindowContentBridge".encode_utf16().collect();
    let mut class = [0u16; 64];
    for &child in children {
        if child == own {
            return true;
        }
        let len = GetClassNameW(child, &mut class).max(0) as usize;
        if class[..len] == bridge[..] {
            return false;
        }
    }
    false
}

fn layered(hwnd: HWND) -> bool {
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0 }
}

/// Re-places us the moment a neighbouring widget moves, resizes, shows or hides. The hook is
/// scoped to that widget's process, so it stays silent otherwise.
unsafe fn follow_neighbours(children: &[HWND], own: HWND) {
    unsafe extern "system" fn moved(_: HWINEVENTHOOK, _: u32, hwnd: HWND, object: i32, child: i32, _: u32, _: u32) {
        if object == OBJID_WINDOW.0 && child == CHILDID_SELF as i32 && GetParent(hwnd).ok() == Some(find_taskbar()) {
            place();
        }
    }
    let mut present = Vec::new();
    for &child in children {
        if child == own || !layered(child) {
            continue;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(child, Some(&mut pid));
        let mut explorer = 0;
        GetWindowThreadProcessId(GetParent(child).unwrap_or_default(), Some(&mut explorer));
        if pid == 0 || pid == explorer || pid == GetCurrentProcessId() {
            continue;
        }
        present.push(pid);
        if with(|b| b.watched.iter().any(|&(p, _)| p == pid)) {
            continue;
        }
        let hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_LOCATIONCHANGE,
            None,
            Some(moved),
            pid,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        if !hook.is_invalid() {
            with(|b| b.watched.push((pid, hook)));
        }
    }
    // Widgets that went away (their app quit) need no hook any more.
    let gone: Vec<HWINEVENTHOOK> = with(|b| {
        let (keep, gone): (Vec<_>, Vec<_>) = b.watched.drain(..).partition(|(pid, _)| present.contains(pid));
        b.watched = keep;
        gone.into_iter().map(|(_, hook)| hook).collect()
    });
    for hook in gone {
        let _ = UnhookWinEvent(hook);
    }
}

/// Screen-x spans of other apps' layered children of the taskbar (battery widgets, network
/// meters...), which sit next to the notification area exactly where we do, and each one's
/// rank in PEERS when it is a BSK widget.
unsafe fn foreign_widgets(children: &[HWND], own: HWND, max_width: i32) -> Vec<(i32, i32, Option<usize>)> {
    let mut spans = Vec::new();
    let mut class = [0u16; 64];
    for &child in children {
        let mut r = RECT::default();
        if child != own
            && layered(child)
            && IsWindowVisible(child).as_bool()
            && GetWindowRect(child, &mut r).is_ok()
            && r.right > r.left
            && r.right - r.left <= max_width
        {
            let len = GetClassNameW(child, &mut class).max(0) as usize;
            let name = String::from_utf16_lossy(&class[..len]);
            spans.push((r.left, r.right, PEERS.iter().position(|p| *p == name)));
        }
    }
    spans
}

/// BSK widgets that share the slot next to the notification area, in a fixed order from it
/// (ordered_right). taskbar-system-bsk keeps the same list.
const PEERS: [&str; 2] = ["TaskbarSystemBskWidget", "TaskbarRadioAtlasBskWidget"];
const OWN_RANK: usize = 1;

/// Right edge for our widget. Widgets that change width (a station name, a faster network
/// rate) used to race for the first free slot next to the notification area and swap places.
/// BSK widgets now keep a fixed order: one ranked nearer the notification area always bounds
/// us (we go left of it, even if it is momentarily on our left), one ranked farther is left
/// alone (it moves left of us). Other apps' widgets are avoided first-fit, as before.
fn ordered_right(mut right: i32, own_rank: usize, others: &[(i32, i32, Option<usize>)], span: i32) -> i32 {
    let mut avoid = Vec::with_capacity(others.len());
    for &(left, end, rank) in others {
        match rank {
            Some(rank) if rank > own_rank => {}
            Some(_) => {
                right = right.min(left);
                avoid.push((left, end));
            }
            None => avoid.push((left, end)),
        }
    }
    free_right(right, &avoid, span)
}

/// Moves left from the notification area until the `span` pixels we need overlap no other
/// widget, so two taskbar widgets never draw on top of each other.
fn free_right(mut right: i32, others: &[(i32, i32)], span: i32) -> i32 {
    while let Some(&(left, _)) = others.iter().find(|&&(l, r)| l < right && r > right - span) {
        right = left;
    }
    right
}

// ---- tray fallback ----

fn tray_data(controller: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: controller,
        uID: TRAY_ID,
        ..Default::default()
    }
}

unsafe fn update_tray(controller: HWND, state: &bar::State) {
    let dpi = GetDpiForWindow(controller).max(96);
    let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16);
    let Some(icon) = bar::icon(size, state, colors(state).0) else { return };
    let mut data = tray_data(controller);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = icon;
    set_tip(&mut data.szTip, &bar::tooltip(state));
    let present = with(|b| b.tray);
    let mut ok = Shell_NotifyIconW(if present { NIM_MODIFY } else { NIM_ADD }, &data).as_bool();
    if ok && !present {
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if !Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool() {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            ok = false;
        }
    }
    with(|b| b.tray = ok);
    let _ = DestroyIcon(icon);
}

unsafe fn remove_tray() {
    let (controller, present) = with(|b| (b.controller, b.tray));
    if present {
        let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(controller));
        with(|b| b.tray = false);
    }
}

fn set_tip(destination: &mut [u16], text: &str) {
    destination.fill(0);
    let mut used = 0;
    for ch in text.chars() {
        let mut units = [0; 2];
        let encoded = ch.encode_utf16(&mut units);
        if used + encoded.len() >= destination.len() {
            break;
        }
        destination[used..used + encoded.len()].copy_from_slice(encoded);
        used += encoded.len();
    }
}

/// Screen rectangle of the widget or tray icon, for anchoring the menu and the panel.
pub unsafe fn anchor() -> RECT {
    let (widget, controller) = with(|b| (b.widget, b.controller));
    let mut rect = RECT::default();
    if !widget.is_invalid() && GetWindowRect(widget, &mut rect).is_ok() {
        return rect;
    }
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: controller,
        uID: TRAY_ID,
        ..Default::default()
    };
    if let Ok(rect) = Shell_NotifyIconGetRect(&id) {
        return rect;
    }
    let mut point = POINT::default();
    let _ = GetCursorPos(&mut point);
    RECT { left: point.x, right: point.x + 1, top: point.y, bottom: point.y + 1 }
}

// ---- menu ----

unsafe fn menu_item(menu: HMENU, id: usize, text: &str, checked: bool) {
    let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(menu, flags, id, &HSTRING::from(text));
}

/// Popup menus follow the taskbar theme, like the system's own tray menus. Win32 menus have no
/// public dark mode: uxtheme ordinals 135 (SetPreferredAppMode) and 136 (FlushMenuThemes) are
/// what Explorer and Notepad++ use. Missing on old builds: the menu then stays light.
unsafe fn apply_menu_theme(light: bool) {
    type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemes = unsafe extern "system" fn();
    type Proc = unsafe extern "system" fn() -> isize;
    // GetModuleHandleW first: LoadLibraryW on every menu would add a reference each time.
    let Ok(uxtheme) = GetModuleHandleW(w!("uxtheme.dll")).or_else(|_| LoadLibraryW(w!("uxtheme.dll"))) else {
        return;
    };
    let ordinal = |n: usize| GetProcAddress(uxtheme, PCSTR(n as *const u8));
    let (Some(set_mode), Some(flush)) = (ordinal(135), ordinal(136)) else {
        return;
    };
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    std::mem::transmute::<Proc, SetPreferredAppMode>(set_mode)(if light { FORCE_LIGHT } else { FORCE_DARK });
    std::mem::transmute::<Proc, FlushMenuThemes>(flush)();
}

/// Where the menu opens: like the system tray flyouts, away from the taskbar edge (down from a
/// top taskbar, up from a bottom one) with a gap, never over the bar. rcExclude keeps that gap
/// when Windows has to flip the menu to fit the screen.
unsafe fn menu_anchor(controller: HWND, point: POINT) -> (i32, i32, TRACK_POPUP_MENU_FLAGS, RECT) {
    let mut bar = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    if SHAppBarMessage(ABM_GETTASKBARPOS, &mut bar) == 0 {
        let none = RECT { left: point.x, top: point.y, right: point.x, bottom: point.y };
        return (point.x, point.y, TPM_BOTTOMALIGN | TPM_RIGHTALIGN, none);
    }
    // The taskbar's DPI: ABM_GETTASKBARPOS leaves hWnd null, so the handle comes from find_taskbar().
    let taskbar = find_taskbar();
    let dpi = GetDpiForWindow(if taskbar.is_invalid() { controller } else { taskbar }).max(96);
    let gap = 12 * dpi as i32 / 96;
    let mut exclude = bar.rc;
    match bar.uEdge {
        ABE_TOP => {
            exclude.bottom += gap;
            (point.x, exclude.bottom, TPM_TOPALIGN | TPM_RIGHTALIGN | TPM_VERTICAL, exclude)
        }
        ABE_LEFT => {
            exclude.right += gap;
            (exclude.right, point.y, TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_HORIZONTAL, exclude)
        }
        ABE_RIGHT => {
            exclude.left -= gap;
            (exclude.left, point.y, TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_HORIZONTAL, exclude)
        }
        _ => {
            exclude.top -= gap;
            (point.x, exclude.top, TPM_BOTTOMALIGN | TPM_RIGHTALIGN | TPM_VERTICAL, exclude)
        }
    }
}

fn saved_eq() -> String {
    StateStore::new().and_then(|s| s.load()).map(|s| s.eq_preset).unwrap_or_else(|_| "flat".to_owned())
}

fn apply_eq(name: &str, id: u8) {
    if let Ok(store) = StateStore::new() {
        let _ = store.set_eq(name);
    }
    window::apply_eq_preset(id);
}

fn saved_flag(reconnect: bool) -> bool {
    StateStore::new().and_then(|s| s.load()).map(|s| if reconnect { s.reconnect } else { s.recording }).unwrap_or(false)
}

unsafe fn show_menu(controller: HWND, point: Option<POINT>) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let state = window::bar_state().unwrap_or_default();
    // The menu takes the foreground, which closes an open panel: the entry only ever opens it.
    menu_item(menu, CMD_OPEN, "Abrir o painel", false);
    menu_item(menu, CMD_RANDOM, "Sintonizar ao acaso", false);
    let resume = if state.running && !state.stopped { "Parar" } else { "Retomar" };
    menu_item(menu, CMD_STOP_RESUME, resume, false);
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    menu_item(menu, CMD_WIDGET, "Mostrar na barra de tarefas", settings::widget_mode());
    menu_item(menu, CMD_TRAY, "Mostrar na bandeja", !settings::widget_mode());
    menu_item(menu, CMD_AUTOSTART, "Iniciar com o Windows", settings::autostart_enabled());
    menu_item(menu, CMD_RECONNECT, "Reconectar se cair", saved_flag(true));
    menu_item(menu, CMD_RECORD, "Gravar stream", saved_flag(false));
    let sleep_label = match window::sleep_left_secs() {
        Some(s) if s >= 60 => format!("Cancelar timer ({} min)", s.div_ceil(60)),
        Some(s) => format!("Cancelar timer ({s} s)"),
        None => "Dormir em 30 minutos".to_owned(),
    };
    menu_item(menu, CMD_SLEEP, &sleep_label, window::sleep_left_secs().is_some());
    menu_item(menu, CMD_HOMEPAGE, "Página da estação", false);
    menu_item(menu, CMD_LYRICS, "Letra sincronizada", false);
    menu_item(menu, CMD_MIXES, "Mixes do histórico", false);
    menu_item(menu, CMD_PODCASTS, "Podcasts", false);
    menu_item(menu, CMD_LOCAL, "Música local", false);
    menu_item(menu, CMD_SUBSONIC, "Subsonic", false);
    menu_item(menu, CMD_EQ_FLAT, "EQ: plano", saved_eq() == "flat");
    menu_item(menu, CMD_EQ_BASS, "EQ: graves", saved_eq() == "bass");
    menu_item(menu, CMD_EQ_VOCAL, "EQ: vocal", saved_eq() == "vocal");
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    menu_item(menu, CMD_COPY, "Copiar diagnóstico", false);
    menu_item(menu, CMD_EXIT, "Sair", false);
    let point = point.unwrap_or_else(|| {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        p
    });
    apply_menu_theme(settings::light_taskbar());
    let (x, y, align, exclude) = menu_anchor(controller, point);
    let params = TPMPARAMS { cbSize: size_of::<TPMPARAMS>() as u32, rcExclude: exclude };
    let _ = SetForegroundWindow(controller);
    let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | align;
    let command = TrackPopupMenuEx(menu, flags.0, x, y, controller, Some(&params)).0 as usize;
    let _ = PostMessageW(controller, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    match command {
        CMD_OPEN => window::show(),
        CMD_RANDOM => window::random(),
        CMD_STOP_RESUME => window::stop_or_resume(),
        CMD_WIDGET | CMD_TRAY => {
            settings::set_widget_mode(command == CMD_WIDGET);
            with(|b| b.failed_widget = false);
            ensure_surface();
            redraw();
        }
        CMD_AUTOSTART => settings::set_autostart(!settings::autostart_enabled()),
        CMD_RECONNECT => {
            if let Ok(store) = StateStore::new() {
                let _ = store.set_reconnect(!saved_flag(true));
            }
            window::apply_player_flags();
        }
        CMD_RECORD => {
            if let Ok(store) = StateStore::new() {
                let _ = store.set_recording(!saved_flag(false));
            }
            window::apply_player_flags();
        }
        CMD_SLEEP => window::cycle_sleep(),
        CMD_HOMEPAGE => {
            if !window::open_current_homepage() {
                message(controller, "A estação não publica uma página.", MB_ICONINFORMATION);
            }
        }
        CMD_LYRICS => window::show_lyrics(),
        CMD_MIXES => window::show_mixes(),
        CMD_PODCASTS => window::show_podcasts(),
        CMD_LOCAL => window::show_local_files(),
        CMD_SUBSONIC => window::show_subsonic(),
        CMD_EQ_FLAT => apply_eq("flat", 0),
        CMD_EQ_BASS => apply_eq("bass", 1),
        CMD_EQ_VOCAL => apply_eq("vocal", 2),
        CMD_COPY => match diag::report() {
            Some(text) if window::copy_text(&text) => {}
            Some(_) => message(controller, "Não foi possível copiar o diagnóstico. Tente novamente.", MB_ICONWARNING),
            None => message(controller, "Ainda não há diagnóstico disponível.", MB_ICONINFORMATION),
        },
        CMD_EXIT => {
            let _ = PostMessageW(controller, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        _ => {}
    }
}

unsafe fn message(owner: HWND, text: &str, icon: MESSAGEBOX_STYLE) {
    MessageBoxW(owner, &HSTRING::from(text), w!("Radio Atlas"), MB_OK | icon);
}

fn context_point(lparam: LPARAM) -> Option<POINT> {
    let point = POINT { x: (lparam.0 as u16 as i16) as i32, y: ((lparam.0 >> 16) as u16 as i16) as i32 };
    if point.x == -1 && point.y == -1 {
        let rect = unsafe { anchor() };
        Some(POINT { x: rect.right, y: rect.top })
    } else {
        Some(point)
    }
}

unsafe extern "system" fn controller_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar_created = with(|b| b.taskbar_created);
    match msg {
        WM_BAR_UPDATE => {
            ensure_surface();
            redraw();
        }
        WM_BAR_OPEN => window::show(),
        WM_BAR_MENU => show_menu(hwnd, (lparam.0 != 0).then(|| context_point(lparam)).flatten()),
        WM_TIMER if wparam.0 == TIMER_ANIMATE => animate(),
        WM_TIMER => {
            if ensure_surface() {
                redraw();
            } else {
                place();
            }
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DPICHANGED => {
            ensure_surface();
            redraw();
        }
        WM_TRAY => match (lparam.0 as u32) & 0xFFFF {
            m if m == NIN_SELECT || m == NIN_SELECT | NINF_KEY => window::toggle(),
            WM_CONTEXTMENU => {
                // Version 4 puts the anchor point in wparam.
                show_menu(hwnd, context_point(LPARAM(wparam.0 as isize)));
            }
            WM_MBUTTONUP => window::random(),
            _ => {}
        },
        WM_CLOSE => {
            remove_tray();
            drop_widget();
            let _ = KillTimer(hwnd, TIMER_PLACE);
            let _ = KillTimer(hwnd, TIMER_ANIMATE);
            CONTROLLER.store(0, Ordering::Relaxed);
            let _ = DestroyWindow(hwnd);
            window::quit();
        }
        m if m == taskbar_created && m != 0 => {
            // Explorer restarted: the old widget and tray icon are gone with it.
            drop_widget();
            with(|b| {
                b.tray = false;
                b.failed_widget = false;
            });
            ensure_surface();
            redraw();
        }
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

unsafe extern "system" fn widget_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONUP => window::toggle(),
        WM_MBUTTONUP => window::random(),
        WM_RBUTTONUP if GetKeyState(VK_SHIFT.0 as i32) < 0 => {
            let _ = PostMessageW(with(|b| b.controller), WM_BAR_MENU, WPARAM(0), LPARAM(0));
        }
        WM_RBUTTONUP => window::stop_or_resume(),
        WM_CONTEXTMENU => {
            let _ = PostMessageW(with(|b| b.controller), WM_BAR_MENU, WPARAM(0), lparam);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16 as i16) as i32;
            if delta != 0 {
                window::bar_volume(if delta > 0 { 5 } else { -5 });
            }
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_edge_skips_overlapping_widgets() {
        // Tray at 1000; a battery widget right next to it, another next to that one.
        assert_eq!(free_right(1000, &[(900, 996), (800, 898)], 50), 800);
        // A widget left with a gap still blocks the space we need.
        assert_eq!(free_right(1000, &[(920, 960)], 100), 920);
        assert_eq!(free_right(1000, &[(100, 300)], 100), 1000);
        assert_eq!(free_right(1000, &[], 100), 1000);
    }

    #[test]
    fn peers_keep_a_fixed_order() {
        // The radio (rank 1) always goes left of the system (rank 0), wherever the system is:
        // when the station name appears, after a redraw grew it over the system, or when the
        // radio took the slot by the tray first.
        assert_eq!(ordered_right(1000, OWN_RANK, &[(900, 996, Some(0))], 284), 900);
        assert_eq!(ordered_right(1000, OWN_RANK, &[(600, 700, Some(0))], 100), 600);
        // The system keeps the tray slot whatever the radio does.
        for radio in [(600, 880), (700, 960), (900, 996), (800, 1000)] {
            assert_eq!(ordered_right(1000, 0, &[(radio.0, radio.1, Some(1))], 100), 1000);
        }
        // Other apps' widgets are still avoided first-fit.
        assert_eq!(ordered_right(1000, 0, &[(950, 1000, None)], 50), 950);
        assert_eq!(ordered_right(1000, OWN_RANK, &[(950, 1000, None), (850, 946, Some(0))], 50), 850);
    }

    #[test]
    fn vertical_taskbar_uses_tray() {
        assert!(horizontal(&RECT { left: -1920, right: 0, top: 1000, bottom: 1080 }));
        assert!(!horizontal(&RECT { left: 0, right: 80, top: 0, bottom: 1080 }));
        assert!(!horizontal(&RECT { left: 0, right: 0, top: 0, bottom: 0 }));
    }

    #[test]
    fn tray_tooltip_is_terminated_without_splitting_surrogates() {
        let mut tip = [99; 4];
        set_tip(&mut tip, "A\u{1F4BB}B");
        assert_eq!(String::from_utf16(&tip[..3]).ok().as_deref(), Some("A\u{1F4BB}"));
        assert_eq!(tip[3], 0);
    }
}
