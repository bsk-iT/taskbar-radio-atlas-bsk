//! taskbar-radio-atlas-bsk. Until the taskbar widget and window land (F4/F5), the binary is a
//! console front end to the core: station directory, caches, saved state and the player.

mod console;
mod globe_window;

use std::io::Write;
use std::process::ExitCode;

use taskbar_radio_atlas_bsk::{api::Client, model, paths, state::StateStore};

const USAGE: &str = "usage:
  taskbar-radio-atlas-bsk --list world
  taskbar-radio-atlas-bsk --list country <CC>
  taskbar-radio-atlas-bsk --list search <text>
  taskbar-radio-atlas-bsk --list random
  taskbar-radio-atlas-bsk --play world|random|country <CC>|search <text>|url <URL>
  taskbar-radio-atlas-bsk --globe [--light] [--bench]
  taskbar-radio-atlas-bsk --state";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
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
            "favorites: {}\nrecent: {}\nvolume: {}\noutput: {}\nallowFakeIp: {}",
            state.favorites.len(),
            state.recent.len(),
            state.volume,
            if state.output.is_empty() { "(system default)" } else { &state.output },
            state.allow_fake_ip
        );
        return Ok(());
    }
    let client = Client::new(paths::cache_dir().ok_or("LOCALAPPDATA is not set")?);
    let stations = match args {
        ["--globe", flags @ ..] if flags.iter().all(|f| ["--light", "--bench"].contains(f)) => {
            return globe_window::run(flags, &client);
        }
        ["--play", source @ ..] => {
            let stations = match source {
                ["world"] => client.world(),
                ["random"] => client.random(&[]),
                ["country", code] => client.country(code),
                ["search", text @ ..] if !text.is_empty() => client.search(&text.join(" ")),
                ["url", url] => {
                    Ok(vec![model::Station { name: url.to_string(), url: url.to_string(), ..Default::default() }])
                }
                _ => return Err(USAGE.into()),
            }?;
            if stations.is_empty() {
                return Err("Nenhuma estação encontrada".into());
            }
            return console::run(stations, client);
        }
        ["--list", "world"] => client.world(),
        ["--list", "country", code] => client.country(code),
        ["--list", "search", text @ ..] if !text.is_empty() => client.search(&text.join(" ")),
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
