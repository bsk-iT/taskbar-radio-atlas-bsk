<p align="center">
  <a href="https://github.com/bsk-iT"><img src="docs/brand/logo.svg" alt="BSK" width="130"></a>
</p>

<h1 align="center">taskbar-radio-atlas-bsk</h1>

<p align="center"><strong>Live radio from around the world, straight from the Windows 11 taskbar.</strong></p>

<p align="center"><a href="README.md">Português</a> · <strong>English</strong></p>

<p align="center">
  <a href="https://github.com/bsk-iT/taskbar-radio-atlas-bsk/releases"><img src="https://img.shields.io/github/v/release/bsk-iT/taskbar-radio-atlas-bsk?label=release&color=ef4444&labelColor=24292f" alt="Latest release"></a>
  <a href="https://github.com/bsk-iT/taskbar-radio-atlas-bsk/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/bsk-iT/taskbar-radio-atlas-bsk/ci.yml?branch=main&label=build&labelColor=24292f" alt="Build"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3b82f6?labelColor=24292f" alt="MIT license"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-2021-dea584?logo=rust&logoColor=white&labelColor=24292f" alt="Rust"></a>
  <a href="#usage"><img src="https://img.shields.io/badge/Windows-11-0078d4?labelColor=24292f" alt="Windows 11"></a>
  <a href="https://github.com/bsk-iT/taskbar-radio-atlas-bsk"><img src="https://img.shields.io/badge/open%20source-GitHub-8b5cf6?logo=github&labelColor=24292f" alt="Open source"></a>
</p>

<p align="center">Built by <a href="https://github.com/bsk-iT">bsk-iT</a> · Native Rust port of <a href="https://github.com/AksharP5/omarchy-radio-atlas">omarchy-radio-atlas</a> by <a href="https://github.com/AksharP5">AksharP5</a></p>

<p align="center">
  <img src="docs/screenshots/taskbar-radio-atlas-bsk.png" alt="Radio Atlas panel: search, globe with the stations' signals, Mundo, Favoritos and Recentes tabs, station list and player" width="420">
</p>

---

A taskbar widget and a compact panel with a spinning globe, search and a player.

**Download:** `taskbar-radio-atlas-bsk.exe` is on the [Releases](https://github.com/bsk-iT/taskbar-radio-atlas-bsk/releases) page. No installation needed.

- **Light:** one portable executable (~1.3 MB), no runtime, no installer. In the taskbar, before the panel is opened, it uses ~4 MB of private memory (~8 MB while playing); after the first open, ~64 MB (the catalog and Direct3D stay loaded). Playing with the panel closed, CPU stays below 1% of one core.
- **No administrator rights:** only Windows' own APIs (Direct2D, Media Foundation, WASAPI).
- **Minimal network:** talks only to the [Radio Browser](https://www.radio-browser.info/) API, to the chosen station's servers and to its logo address (playlists and redirects may point to other hosts). Non-public addresses (private ranges, loopback, link-local) are refused; the only exception is `198.18.0.0/15`, allowed with `"allowFakeIp": true` in `state.json` for fake-IP proxies.

The interface is in Portuguese.

## Features

| Part | Contents |
|---|---|
| Core | Radio Browser API, built-in map, saved state |
| Player | MP3, AAC/AAC+, Ogg Opus and Vorbis; ICY titles; volume, audio output, media keys; optional in the taskbar menu: reconnect when the stream drops, sleep in 30 min (fade), record the stream; ListenBrainz scrobbling with `--listenbrainz <token>`; configurable lossless FLAC addon with `--addons add <url>` (plays the lossless copy when the addon matches the track, otherwise YouTube); preset EQ (flat/bass/vocal in the taskbar menu or `--eq`) |
| Globe | Direct2D with inertia, zoom from 0.72× to 24×, landing on the nearest station, light and dark themes |
| Panel | BSK RADIO lettering, compact globe, search, Mundo/Top/Gêneros/Idiomas/Músicas/Favoritos/Recentes tabs (World, Top, Genres, Languages, Music, Favorites, Recents; a genre or language opens its stations; Músicas searches YouTube Music tracks and plays them with seek and an automatic queue), list, synced lyrics (`L` key), podcasts with resume (`P` key), local music from the configured folder (`O` key), your Subsonic library (taskbar menu), mixes from your history (`M` key), player with a progress bar for tracks, station logo tinting the accent color, station page in the taskbar menu, audio output, shortcuts, light or dark following the Windows taskbar, in the BSK colors |
| Taskbar | widget with an equalizer and the station name, tray icon as a fallback, start with Windows, diagnostics |

## Usage

Run `taskbar-radio-atlas-bsk.exe`. An equalizer appears in the taskbar, next to the notification area, with the station name while something plays. The bars move while playing (even when muted), stay still while connecting or paused, and sit low when stopped. The release build turns **Iniciar com o Windows** (start with Windows) on by default; turn it off in the menu if you prefer.

| In the taskbar | Action |
|---|---|
| Left click | Opens or closes the panel |
| Middle click | Tunes a random station without opening the panel |
| Right click | Stops or resumes |
| Wheel | Volume (steps of 5) |
| `Shift` + right click | Menu: open the panel, random, stop/resume, taskbar or tray, start with Windows, copy diagnostics, quit |

If the taskbar is vertical or the widget cannot be created, the app uses a tray icon: left click opens or closes the panel, middle click tunes at random and right click shows the menu.

The panel and the menu open away from the taskbar, next to the widget or the tray icon (above it, below if the taskbar is at the top, or beside it if the taskbar is vertical), and close on an outside click or with `Esc`. In the panel, drag the globe to spin it, use the wheel to zoom, and click a signal to play it or a country to list its stations. Keyboard shortcuts:

| Key | Action |
|---|---|
| `/` | Search by station, country or genre |
| `↑` / `↓`, `Enter` | Select and play |
| `Space` | Play or pause |
| `R` | Tune at random |
| `F` | Favorite the selected station |
| `M`, `+` / `-` | Mute, volume |
| `Tab` / `Shift` + `Tab` | Move focus |
| `Esc` | Close the output menu if open; otherwise, with text in the focused search box, clear it; otherwise, close the panel |

## Command line

```text
taskbar-radio-atlas-bsk.exe --startup    start in the taskbar without opening the panel
taskbar-radio-atlas-bsk.exe --quit       close the running instance
taskbar-radio-atlas-bsk.exe --list world | random | country <CC> | search <text>
taskbar-radio-atlas-bsk.exe --top [clicks|votes]
taskbar-radio-atlas-bsk.exe --tags | --languages
taskbar-radio-atlas-bsk.exe --more-like <uuid>
taskbar-radio-atlas-bsk.exe --vote <uuid>
taskbar-radio-atlas-bsk.exe --export <path>     favorites to M3U
taskbar-radio-atlas-bsk.exe --import <path>     import favorites (M3U or JSON)
taskbar-radio-atlas-bsk.exe --listenbrainz <token|--off>
taskbar-radio-atlas-bsk.exe --podcasts add <url> | remove <url>
taskbar-radio-atlas-bsk.exe --local-dir <folder|off>
taskbar-radio-atlas-bsk.exe --subsonic add <base> <user> <password>
taskbar-radio-atlas-bsk.exe --state
taskbar-radio-atlas-bsk.exe --bench
```

- Running the executable again while the app is running only opens the panel.
- `--list` prints stations to the console.
- `--state` prints a summary of the state saved in `%LOCALAPPDATA%\taskbar-radio-atlas-bsk\state.json` (favorites, recents, volume, output).
- `--bench` measures the panel's drawing time with 5,000 synthetic signals.

Diagnostics go to `%LOCALAPPDATA%\taskbar-radio-atlas-bsk\diagnostics.log` (menu **Copiar diagnóstico**).

## Building

Requirements: Rust (MSVC toolchain) and Visual Studio Build Tools with the Windows SDK.

```sh
cargo build --release
```

## License

[MIT](LICENSE).

Third-party notices, including the original project, are in [NOTICE](NOTICE).
