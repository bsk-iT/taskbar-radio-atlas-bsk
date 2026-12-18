#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! taskbar-radio-atlas-bsk: the Radio Atlas taskbar widget and its panel, plus a few console
//! commands for the core (station directory, caches and saved state).

mod bar;
mod diag;
mod settings;
mod widget;
mod window;

use std::io::Write;
use std::process::ExitCode;

use taskbar_radio_atlas_bsk::{
    addons, api::Client, model, paths, player::eq::EqPreset, podcasts, scrobble, state::StateStore,
};

const USAGE: &str = "usage:
  taskbar-radio-atlas-bsk              open the panel (starting in the taskbar if needed)
  taskbar-radio-atlas-bsk --startup    start in the taskbar without opening the panel
  taskbar-radio-atlas-bsk --quit       close the running instance
  taskbar-radio-atlas-bsk --list world
  taskbar-radio-atlas-bsk --list country <CC>
  taskbar-radio-atlas-bsk --list search <text>
  taskbar-radio-atlas-bsk --list random
  taskbar-radio-atlas-bsk --top [clicks|votes]
  taskbar-radio-atlas-bsk --tags
  taskbar-radio-atlas-bsk --languages
  taskbar-radio-atlas-bsk --more-like <uuid>
  taskbar-radio-atlas-bsk --vote <uuid>
  taskbar-radio-atlas-bsk --export <path>     favorites as M3U
  taskbar-radio-atlas-bsk --import <path>     merge M3U/JSON favorites
  taskbar-radio-atlas-bsk --listenbrainz <token|--off>
  taskbar-radio-atlas-bsk --addons [add <url>|remove <url>]
  taskbar-radio-atlas-bsk --eq [flat|bass|vocal]
  taskbar-radio-atlas-bsk --podcasts [add <url>|remove <url>]
  taskbar-radio-atlas-bsk --local-dir [path|off]
  taskbar-radio-atlas-bsk --subsonic [add <base> <user> <password>|off]
  taskbar-radio-atlas-bsk --state
  taskbar-radio-atlas-bsk --bench";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if !args.is_empty() && args != [settings::STARTUP_ARG] {
        // A GUI-subsystem exe has no console; borrow the terminal that started it.
        use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> Result<(), String> {
    if args == ["--state"] {
        let state = StateStore::new().and_then(|store| store.load()).map_err(|e| e.to_string())?;
        println!(
            "favorites: {}\nrecent: {}\nvolume: {}\noutput: {}\nallowFakeIp: {}\nreconnect: {}\nrecording: {}\nlistenbrainz: {}\nupdateChecked: {}\neq: {}\naddons: {}\npodcasts: {}\nmusicDir: {}\nsubsonic: {}",
            state.favorites.len(),
            state.recent.len(),
            state.volume,
            if state.output.is_empty() { "(system default)" } else { &state.output },
            state.allow_fake_ip,
            state.reconnect,
            state.recording,
            if state.listenbrainz_token.is_empty() { "off" } else { "on" },
            if state.update_checked.is_empty() { "(never)" } else { &state.update_checked },
            state.eq_preset,
            state.addons.len(),
            state.podcasts.len(),
            if state.music_dir.is_empty() { "(unset)" } else { &state.music_dir },
            state.subsonic.as_ref().map(|c| c.base.as_str()).unwrap_or("(unset)")
        );
        return Ok(());
    }
    let client = Client::new(paths::cache_dir().ok_or("LOCALAPPDATA is not set")?);
    if matches!(args, ["--tags"] | ["--languages"]) {
        let rows = if args[0] == "--tags" { client.tags()? } else { client.languages()? };
        for row in &rows {
            println!("{} · {}", row.name, row.count);
        }
        eprintln!("{} items", rows.len());
        return Ok(());
    }
    let stations = match args {
        [] | [settings::STARTUP_ARG] => return run_app(client, args.is_empty()),
        ["--quit"] => {
            return if widget::quit_running() { Ok(()) } else { Err("Radio Atlas não está aberto".into()) };
        }
        ["--bench"] => return window::run(client, true, true),
        ["--list", "world"] => client.world(),
        ["--list", "country", code] => client.country(code),
        ["--list", "search", text @ ..] if !text.is_empty() => client.search(&text.join(" ")),
        ["--top"] | ["--top", "clicks"] => client.top("clickcount", 100),
        ["--top", "votes"] => client.top("votes", 100),
        ["--more-like", uuid] => client.resolve(uuid).and_then(|rows| match rows.into_iter().next() {
            Some(station) => client.more_like(&station),
            None => Err("Estação não encontrada".into()),
        }),
        ["--addons"] => {
            let state = StateStore::new().and_then(|s| s.load()).map_err(|e| e.to_string())?;
            for entry in &state.addons {
                println!("{}\t{}", entry.name, entry.url);
            }
            eprintln!("{} addons", state.addons.len());
            return Ok(());
        }
        ["--addons", "add", url] => {
            let store = StateStore::new().map_err(|e| e.to_string())?;
            let client = addons::Client::new(url).ok_or_else(|| "URL de addon inválida".to_string())?;
            let manifest = client.manifest()?;
            let name = manifest.name.clone();
            store.add_addon(client.base(), &name).map_err(|e| e.to_string())?;
            println!("addon registrado: {name} ({})", client.base());
            return Ok(());
        }
        ["--addons", "remove", url] => {
            StateStore::new().map_err(|e| e.to_string())?.remove_addon(url).map_err(|e| e.to_string())?;
            println!("addon removido: {url}");
            return Ok(());
        }
        ["--eq"] => {
            let state = StateStore::new().and_then(|s| s.load()).map_err(|e| e.to_string())?;
            println!("eq: {}", state.eq_preset);
            return Ok(());
        }
        ["--eq", name] => {
            let preset =
                EqPreset::from_name(name).ok_or_else(|| "preset inválido: use flat, bass ou vocal".to_string())?;
            StateStore::new().map_err(|e| e.to_string())?.set_eq(preset.name()).map_err(|e| e.to_string())?;
            println!("eq: {}", preset.name());
            return Ok(());
        }
        ["--podcasts"] => {
            let state = StateStore::new().and_then(|s| s.load()).map_err(|e| e.to_string())?;
            for feed in &state.podcasts {
                println!("{}\t{}", feed.title, feed.url);
            }
            eprintln!("{} feeds", state.podcasts.len());
            return Ok(());
        }
        ["--podcasts", "add", url] => {
            let store = StateStore::new().map_err(|e| e.to_string())?;
            let feed = podcasts::fetch_feed(url)?;
            store.add_feed(url, &feed.title).map_err(|e| e.to_string())?;
            println!("feed registrado: {} ({} episódios)", feed.title, feed.episodes.len());
            return Ok(());
        }
        ["--podcasts", "remove", url] => {
            StateStore::new().map_err(|e| e.to_string())?.remove_feed(url).map_err(|e| e.to_string())?;
            println!("feed removido: {url}");
            return Ok(());
        }
        ["--local-dir"] => {
            let state = StateStore::new().and_then(|s| s.load()).map_err(|e| e.to_string())?;
            println!("musicDir: {}", if state.music_dir.is_empty() { "(unset)" } else { &state.music_dir });
            return Ok(());
        }
        ["--local-dir", "off"] => {
            StateStore::new().map_err(|e| e.to_string())?.set_music_dir("").map_err(|e| e.to_string())?;
            println!("musicDir desligado");
            return Ok(());
        }
        ["--local-dir", path] => {
            if !std::path::Path::new(path).is_dir() {
                return Err("pasta não encontrada".into());
            }
            StateStore::new().map_err(|e| e.to_string())?.set_music_dir(path).map_err(|e| e.to_string())?;
            println!("musicDir: {path}");
            return Ok(());
        }
        ["--subsonic"] => {
            let state = StateStore::new().and_then(|s| s.load()).map_err(|e| e.to_string())?;
            match &state.subsonic {
                Some(config) => println!("subsonic: {} {}\n(user: {})", config.base, "", config.username),
                None => println!("subsonic: (unset)"),
            }
            return Ok(());
        }
        ["--subsonic", "off"] => {
            StateStore::new().map_err(|e| e.to_string())?.clear_subsonic().map_err(|e| e.to_string())?;
            println!("subsonic desligado");
            return Ok(());
        }
        ["--subsonic", "add", base, user, password] => {
            let store = StateStore::new().map_err(|e| e.to_string())?;
            let base = taskbar_radio_atlas_bsk::subsonic::valid_base(base)
                .ok_or_else(|| "URL do servidor inválida".to_string())?;
            let config = taskbar_radio_atlas_bsk::subsonic::Config { base, username: user.to_string() };
            let client = taskbar_radio_atlas_bsk::subsonic::Client::with_password(config.clone(), password.as_bytes());
            client.ping()?;
            let protected = taskbar_radio_atlas_bsk::subsonic::protect(password.as_bytes())?;
            store
                .set_subsonic(&config, &taskbar_radio_atlas_bsk::subsonic::b64_encode(&protected))
                .map_err(|e| e.to_string())?;
            println!(
                "subsonic registrado: {} (usuário {user}) — a senha fica visível no histórico do shell",
                config.base
            );
            return Ok(());
        }
        ["--vote", uuid] => {
            client.vote(uuid);
            println!("voto registrado para {uuid}");
            return Ok(());
        }
        ["--export", path] => {
            let state = StateStore::new().and_then(|s| s.load()).map_err(|e| e.to_string())?;
            std::fs::write(path, model::stations_to_m3u(&state.favorites)).map_err(|e| e.to_string())?;
            println!("{} favoritos exportados para {path}", state.favorites.len());
            return Ok(());
        }
        ["--import", path] => {
            let store = StateStore::new().map_err(|e| e.to_string())?;
            let before = store.load().map_err(|e| e.to_string())?.favorites.len();
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let stations = if text.trim_start().starts_with('[') {
                model::stations_from_json(&text)?
            } else {
                model::parse_m3u(&text)
            };
            let after = store.import_favorites(&stations).map_err(|e| e.to_string())?.favorites.len();
            println!("{} importadas, {} novas (total {after})", stations.len(), after - before);
            return Ok(());
        }
        ["--listenbrainz", "off" | "--off"] => {
            StateStore::new().map_err(|e| e.to_string())?.set_listenbrainz_token("").map_err(|e| e.to_string())?;
            println!("ListenBrainz desligado");
            return Ok(());
        }
        ["--listenbrainz", token] => {
            let user = scrobble::validate_token(token)?;
            StateStore::new()
                .map_err(|e| e.to_string())?
                .set_listenbrainz_token(token.trim())
                .map_err(|e| e.to_string())?;
            println!("ListenBrainz ligado para {user}");
            return Ok(());
        }
        ["--list", "random"] => {
            // Like radio-fetch:440-446, unreadable saved state only drops the history exclusions.
            let recent = StateStore::new().and_then(|s| s.load()).map(|s| s.recent).unwrap_or_default();
            let excluded: Vec<&str> = recent.iter().map(|s| s.uuid.as_str()).collect();
            client.random(&excluded)
        }
        _ => return Err(USAGE.into()),
    };
    let printed = stations.map(|stations| {
        let mut out = std::io::stdout().lock();
        for station in &stations {
            let _ = writeln!(out, "{}  ·  {}", station.name, model::station_details(station, Some(2)));
        }
        let _ = out.flush();
        eprintln!("{} stations", stations.len());
    });
    // A stale cache answers at once and refreshes behind it; the process must outlive that.
    client.wait_for_refreshes();
    printed
}

/// One instance per user session: a second launch opens the running one's panel.
fn run_app(client: Client, open: bool) -> Result<(), String> {
    use windows::core::w;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        let mutex = CreateMutexW(None, false, w!(r"Local\taskbar-radio-atlas-bsk")).map_err(|e| e.to_string())?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(mutex);
            // The first instance may still be starting: give its controller a few seconds.
            if open && !(0..50).any(|_| widget::open_running() || sleep_100ms()) {
                // Started from Explorer there is no console: say it in a dialog.
                use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
                let text = "O Radio Atlas já está iniciando. Tente de novo em instantes.";
                MessageBoxW(None, &windows::core::HSTRING::from(text), w!("Radio Atlas"), MB_OK | MB_ICONINFORMATION);
                return Err(text.into());
            }
            return Ok(());
        }
        settings::ensure_autostart();
        diag::start();
        let result = window::run(client, false, open);
        let _ = CloseHandle(mutex);
        result
    }
}

/// Always false, so it can sit in a retry condition.
fn sleep_100ms() -> bool {
    std::thread::sleep(std::time::Duration::from_millis(100));
    false
}
