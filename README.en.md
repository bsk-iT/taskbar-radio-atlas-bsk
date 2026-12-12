# taskbar-radio-atlas-bsk

Live radio from around the world, straight from the Windows 11 taskbar: a taskbar widget and a compact panel with a spinning globe, search and a player. Native Rust port of [omarchy-radio-atlas](https://github.com/AksharP5/omarchy-radio-atlas) (Linux/Quickshell).

<p align="center"><a href="README.md">Português</a> · <strong>English</strong></p>

<p align="center">
  <img src="docs/screenshots/taskbar-radio-atlas-bsk.png" alt="Radio Atlas panel: search, globe with the stations' signals, Mundo, Favoritos and Recentes tabs, station list and player" width="420">
</p>

---

**Download:** `taskbar-radio-atlas-bsk.exe` is on the [Releases](https://github.com/bsk-iT/taskbar-radio-atlas-bsk/releases) page. No installation needed.

- **Light:** one portable executable (~1.3 MB), no runtime, no installer. In the taskbar, before the panel is opened, it uses ~4 MB of private memory (~8 MB while playing); after the first open, ~64 MB (the catalog and Direct3D stay loaded). Playing with the panel closed, CPU stays below 1% of one core.
- **No administrator rights:** only Windows' own APIs (Direct2D, Media Foundation, WASAPI).
- **Minimal network:** talks only to the [Radio Browser](https://www.radio-browser.info/) API, to the chosen station's servers and to its logo address (playlists and redirects may point to other hosts). Non-public addresses (private ranges, loopback, link-local) are refused; the only exception is `198.18.0.0/15`, allowed with `"allowFakeIp": true` in `state.json` for fake-IP proxies.

The interface is in Portuguese.

## Features

| Part | Contents |
|---|---|
| Core | Radio Browser API, built-in map, saved state |
| Player | MP3, AAC/AAC+, Ogg Opus and Vorbis; ICY titles; volume, audio output, media keys |
| Globe | Direct2D with inertia, zoom from 0.72× to 24×, landing on the nearest station, light and dark themes |
| Panel | BSK RADIO lettering, compact globe, search, Mundo/Favoritos/Recentes tabs, list, player, station logo, audio output, shortcuts, light or dark following the Windows taskbar, in the BSK colors |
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
