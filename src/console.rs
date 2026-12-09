//! Console harness for the player until the window lands (F4): a hidden window hosts the Windows
//! media controls (media keys), stdin drives the player, status changes are printed.

use std::cell::RefCell;
use std::io::BufRead;

use taskbar_radio_atlas_bsk::{
    api::Client,
    model::Station,
    player::{self, Player, Status},
    smtc::{Button, MediaControls},
    state::StateStore,
};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_STATUS: u32 = WM_APP + 1;

pub const HELP: &str = "comandos: p play/pause · s parar · n próxima · b anterior · v N volume · + / - · m mudo · o saídas · o N escolher saída (0 = padrão) · q sair";

struct App {
    player: Player,
    controls: Option<MediaControls>,
    store: Option<StateStore>,
    client: Client,
    last: Status,
    recorded: String,
    clicked: String,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

pub fn run(stations: Vec<Station>, client: Client) -> Result<(), String> {
    let store = StateStore::new().ok();
    let (volume, output) =
        store.as_ref().and_then(|s| s.load().ok()).map(|s| (s.volume, s.output)).unwrap_or((70, String::new()));
    unsafe {
        // The media controls belong to a UI thread, as they will in the real window.
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|e| e.to_string())?;
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = w!("TaskbarRadioAtlasBskConsole");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("Radio Atlas"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )
        .map_err(|e| e.to_string())?;
        let raw = hwnd.0 as isize;
        let player = Player::new(volume, &output, move || {
            let _ = PostMessageW(HWND(raw as _), WM_STATUS, WPARAM(0), LPARAM(0));
        });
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
        APP.with(|app| {
            *app.borrow_mut() = Some(App {
                player: player.clone(),
                controls,
                store,
                client,
                last: Status::default(),
                recorded: String::new(),
                clicked: String::new(),
            })
        });
        eprintln!("{HELP}");
        player.play(stations, 0);
        let input = player.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if !command(&input, line.trim()) {
                    break;
                }
            }
            let _ = PostMessageW(HWND(raw as _), WM_CLOSE, WPARAM(0), LPARAM(0));
        });
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        APP.with(|app| app.borrow_mut().take());
        player.quit();
    }
    Ok(())
}

/// Returns false to quit.
fn command(player: &Player, line: &str) -> bool {
    match line.split_whitespace().collect::<Vec<_>>()[..] {
        ["q"] => return false,
        ["p"] => player.toggle(),
        ["s"] => player.stop(),
        ["n"] => player.next(),
        ["b"] => player.previous(),
        ["m"] => player.toggle_mute(),
        ["+"] => player.change_volume(5),
        ["-"] => player.change_volume(-5),
        ["v", n] => match n.parse::<u8>() {
            Ok(n) if n <= 100 => player.set_volume(n),
            _ => eprintln!("volume: 0 a 100"),
        },
        ["o"] => match player::outputs() {
            Ok(outputs) => {
                eprintln!("0: Padrão do sistema");
                for (i, o) in outputs.iter().enumerate() {
                    eprintln!("{}: {}", i + 1, o.label);
                }
            }
            Err(e) => eprintln!("{e}"),
        },
        ["o", n] => {
            let id = match n.parse::<usize>() {
                Ok(0) => Ok(String::new()),
                Ok(i) => {
                    player::outputs().and_then(|o| o.get(i - 1).map(|o| o.id.clone()).ok_or("saída inexistente".into()))
                }
                Err(_) => Err("saída inexistente".into()),
            };
            if let Err(e) = id.and_then(|id| player.set_output(&id)) {
                eprintln!("{e}");
            }
        }
        [] => {}
        _ => eprintln!("{HELP}"),
    }
    true
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_STATUS => {
            APP.with(|app| {
                if let Some(app) = app.borrow_mut().as_mut() {
                    on_status(app);
                }
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn on_status(app: &mut App) {
    let status = app.player.status();
    let uuid = status.station.as_ref().map(|s| s.uuid.clone()).unwrap_or_default();
    println!("{}", line(&status));
    if let Some(controls) = &app.controls {
        if let Err(e) = controls.update(&status) {
            eprintln!("media controls: {e}");
        }
    }
    if let Some(store) = &app.store {
        if status.volume != app.last.volume {
            let _ = store.set_volume(status.volume as u32);
        }
        if status.output != app.last.output {
            let _ = store.set_output(&status.output);
        }
        // One history entry per play, once audio arrived (RadioAtlas.qml applyPlayerState).
        if status.loaded && uuid != app.recorded {
            if let Some(station) = &status.station {
                let _ = store.played(station);
            }
            app.recorded = uuid.clone();
        }
    }
    if !status.running {
        app.recorded.clear();
    }
    // Radio Browser's click counter, once per station started.
    let playing = status.running && !status.stopped && status.error.is_empty();
    if playing && uuid != app.clicked {
        app.client.click(&uuid);
        app.clicked = uuid;
    } else if !playing {
        app.clicked.clear();
    }
    app.last = status;
}

fn line(status: &Status) -> String {
    let state = if !status.running {
        "parado"
    } else if !status.error.is_empty() {
        "falha"
    } else if status.stopped {
        "parado"
    } else if status.paused {
        "pausado"
    } else if status.loaded {
        "tocando"
    } else {
        "conectando"
    };
    let name = status.station.as_ref().map(|s| s.name.as_str()).unwrap_or("");
    let mut out = format!("[{state}] {}/{} {name}", status.position.map_or(0, |p| p + 1), status.count);
    if !status.title.is_empty() {
        out += &format!(" — {}", status.title);
    }
    out += &format!("  vol {}{}", status.volume, if status.muted { " (mudo)" } else { "" });
    if !status.error.is_empty() {
        out += &format!("  {}: {}", status.error, status.error_detail);
    }
    out
}
