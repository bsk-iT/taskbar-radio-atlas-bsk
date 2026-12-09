# Radio Atlas v0.2.0 — backend spec

## 0. Facts

- Version: `manifest.json:5` = `0.2.0`. Plugin id `akshar.radio-atlas`, `keepLoaded: true`, panel + bar widget (`manifest.json:2-38`).
- Backend is shell/Python/Lua, not a daemon. QML spawns helpers through `RadioProcess.qml` (60 s default timeout, SIGTERM on stop, exit 127 if spawn fails: `RadioProcess.qml:12-50`).
- All helpers require `XDG_RUNTIME_DIR`; `radio-fetch`, `radio-player`, `radio-state`, `radio-session` set `umask 077` and mode-700 dirs (`radio-fetch:1-10`, `radio-player:1-9`, `radio-state:1-13`).

---

## 1. Radio Browser API

### 1.1 Mirrors

`Radio Browser` hostname discovery (`radio-fetch:37-54`):

1. `getent ahostsv4 all.api.radio-browser.info` → unique IPv4s.
2. For each IP: `getent hosts <ip>` → first hostname.
3. Accept only `^[A-Za-z0-9.-]+\.api\.radio-browser\.info$`; prefix `https://`.
4. Dedupe, `shuf`.
5. If none: fallback `https://all.api.radio-browser.info`.

### 1.2 User agent

`Radio Atlas/<version> (https://github.com/AksharP5/omarchy-radio-atlas)` — `radio-fetch:17-18`, `radio-player:651-654`.

### 1.3 Request envelope

Every station request (`radio-fetch:98-129`):

| Item | Value |
|---|---|
| curl | `setpriv --pdeathsig TERM curl --fail --silent --show-error` |
| connect timeout | 4 s |
| max time | 12 s; **45 s** when `max_records >= 500` |
| retries | `--retry 3 --retry-all-errors --retry-delay 0 --retry-max-time <max_time>` |
| protocol | `--proto '=https'` only |
| max body | `--max-filesize 4194304` |
| validation | HTTP OK, file size ≤ 4,194,304, body is one JSON array with ≤ `max_records` rows |
| mirror loop | Try shuffled mirrors in order; on failure try next; last stderr returned, exit 1 |

`setpriv --pdeathsig TERM` → Windows: job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.

### 1.4 Endpoints and params

All are `GET`, params URL-encoded with `--data-urlencode`.

| Action | Endpoint | Params | Record cap | Source |
|---|---|---|---|---|
| world | `/json/stations/search` | `has_geo_info=true`, `hidebroken=true`, `order=clickcount`, `reverse=true`, `limit=500` | 500 | `radio-fetch:198-207` |
| country | `/json/stations/bycountrycodeexact/{CC}` | `hidebroken=true`, `order=clickcount`, `reverse=true`, `limit=25` | 25 | `radio-fetch:213-225` |
| search name | `/json/stations/search` | `name={q}`, `hidebroken=true`, `order=clickcount`, `reverse=true`, `limit=80` | 80 | `radio-fetch:330-336` |
| search country | `/json/stations/search` | `country={q}` **or** `countrycode={CC}`, `hidebroken=true`, `order=clickcount`, `reverse=true`, `limit=80` | 80 | `radio-fetch:316-344` |
| search tag | `/json/stations/search` | `tag={q}`, same + `limit=80` | 80 | `radio-fetch:346-352` |
| world-more | `/json/stations/search` | `hidebroken=true`, `order=random`, `limit=500` | 500 | `radio-fetch:371-388` |
| random | `/json/stations/search` | `hidebroken=true`, `order=random`, `limit=60` | 60 | `radio-fetch:452-455` |
| resolve | `/json/stations/byuuid` | `uuids=<comma list>` | comma count + 1 | `radio-fetch:390-399` |
| click count | `/json/url/{uuid}` | none | — | `radio-player:651-656` |

Search runs 3 requests in parallel; all must succeed or returns “Station service is unavailable” (`radio-fetch:313-368`). Search country mapping: `assets/country-search.json` maps lowercased exact query → 2-letter code; hit uses `countrycode`, miss uses `country=<query>` (`radio-fetch:316-326`).

Click count is fire-and-forget: detached `timeout --kill-after=1 4 curl --max-time 4`, HTTPS, same UA, output `/dev/null`; only when UUID matches `^[0-9A-Fa-f-]{20,}$` (`radio-player:651-656`). It uses hardcoded `https://all.api.radio-browser.info`, not a discovered mirror.

### 1.5 Normalization

`radio-fetch:57-96`. Applies `[:500]`, maps each row, filters, dedupes by UUID, caps 500.

| Field | Source | Transform |
|---|---|---|
| `uuid` | `stationuuid` | compact, ≤64 |
| `name` | `name` | spaces cleaned, ≤160, empty → `"Unknown station"` |
| `url` | `url_resolved` else `url` | compact, ≤2048, must match `^https?://` |
| `homepage` | `homepage` | compact, ≤2048 |
| `favicon` | `favicon` | compact, ≤2048 |
| `country` | `country` | clean, ≤100 |
| `countryCode` | `countrycode` | clean, ≤2, uppercase |
| `state` | `state` | clean, ≤100 |
| `language` | `language` | clean, ≤120 |
| `tags` | `tags` | clean, ≤500 |
| `codec` | `codec` | clean, ≤32 |
| `bitrate` | `bitrate` | number or 0 |
| `votes` | `votes` | number or 0 |
| `clicks` | `clickcount` | number or 0 |
| `latitude` | `geo_lat` | number or null; −90…90 |
| `longitude` | `geo_long` | number or null; −180…180 |

`clean` replaces CR/LF/TAB with space and collapses `  +`; `compact` removes those chars. Rows with empty UUID, non-HTTP URL, or out-of-range coords are dropped.

### 1.6 Caching

Paths (`radio-fetch:6-14`, `radio-player:6-18`):

| Data | Path |
|---|---|
| runtime | `$XDG_RUNTIME_DIR/omarchy-radio-atlas/` |
| world runtime | `runtime/world.json` |
| results runtime | `runtime/results.json` |
| world cache | `${XDG_CACHE_HOME:-~/.cache}/omarchy-radio-atlas/world.json` |
| country cache | `…/omarchy-radio-atlas/countries/{CC}.json` |
| locks | `…/world.lock`, `countries/{CC}.lock` |
| favicon cache | `…/omarchy-radio-atlas/favicons/raster-v1/<sha256(url)>` |

Formatter: compact JSON array (`jq -c`), same normalized schema. World cache valid when non-empty, ≤500 rows, ≤4 MiB (`radio-fetch:141-149`). Country cache valid when ≤25 rows, ≤4 MiB, every `countryCode == CC` (`radio-fetch:150-160`). TTL: 1440 min (24 h) for both (`radio-fetch:20-21`); age check is `find -mmin -1440` (`radio-fetch:273`, `301`).

World fetch: valid cache → publish to both `world.json` and `results.json`, print, stale → background refresh. Else synchronous refresh (`radio-fetch:289-310`). Country fetch: valid country cache → publish; stale → background refresh. Else derive from world cache, take first 100 matching rows, publish, background refresh. Else synchronous fetch (`radio-fetch:244-287`).

Background refresh: `setsid python3 radio-run 90 --independent radio-fetch refresh-world|refresh-country <CC>` (`radio-fetch:208-235`). `flock -n` prevents duplicate refresh (`radio-fetch:404-414`).

Writes are temp-file + `mv` in same directory (`publish_copy` `radio-fetch:132-139`; `store_results` `radio-fetch:164-174`).

### 1.7 Progressive expansion

QML side (`RadioAtlas.qml:362-367`, `1439-1449`, `1155-1195`):

- Limit `worldStationLimit = 5000` (`RadioAtlas.qml:55`).
- On open: `scheduleWorldExpansion(800)`; delay clamped to ≥500 ms.
- After world fetch: 1200 ms.
- First timer fires `radio-fetch world-more`.
- Exit handling increments `worldExpansionMisses` before checks:
  - failure → 30 s.
  - empty/invalid → 30 s.
  - merged adds 0 → 10 s.
  - added >0 → reset misses, merge, 1600 ms.
- Stop when closed, ≥5000 stations, or 3 consecutive misses.
- Merge uses `RadioModel.mergeStations(primary, secondary, 5000)`; new rows replace duplicates (`RadioModel.js:497-507`).

---

## 2. Player

### 2.1 Files

`radio-player:6-28`: `mpv.sock`, `playlist.m3u`, `playlist.json`, `play-selection.json`, `status.json`, `player.pid`, `proxy.sock`, `player.generation`, `mpv.log`; `settings.lock` fd 7, `player.lock` fd 8. State at `${XDG_DATA_HOME:-~/.local/share}/radio-atlas/state.json`.

### 2.2 Process identity

`/proc/<pid>/stat` field 22 start time; `player.pid` stores `"pid starttime"`; `player_alive` requires both match; group kill `kill -- -pid` then `SIGKILL`; waits 100×20 ms + 50×20 ms (`radio-player:30-78`). Windows: `GetProcessTimes` creation time + job object.

### 2.3 mpv launch

`radio-player:578-620`:

```
MALLOC_ARENA_MAX=2
prlimit --as=1073741824:1073741824 --core=0:0 --
mpv
  --no-video --force-window=no --audio-display=no
  --audio-client-name="Radio Atlas"
  --idle=yes --pause=no --keep-open=no --loop-file=no
  --loop-playlist=inf --playlist-start=0 --shuffle=no
  --cache-secs=20 --demuxer-max-bytes=8MiB --demuxer-max-back-bytes=2MiB
  --network-timeout=30
  --load-unsafe-playlists=no --load-scripts=no --ytdl=no
  --volume=<state.volume or 70> --volume-max=100
  --input-ipc-server=<runtime>/mpv.sock
  --script=<radio-status.lua> --playlist=<runtime>/playlist.m3u
  --no-terminal --really-quiet
  --audio-device=pipewire/<state.output>   (or auto)
```

Spawned through `radio-session` (proxy + MPRIS + sandbox); env `RADIO_ATLAS_STATUS_FILE`, `RADIO_ATLAS_QUEUE_FILE`; stdout/stderr → `mpv.log` (`radio-player:616-619`). Socket wait: 150×20 ms = 3 s (`radio-player:629-637`).

Windows equivalents: `libmpv` DLL or MF; `prlimit` → job object memory limit (`JOBOBJECT_EXTENDED_LIMIT_INFORMATION.ProcessMemoryLimit`) + `SetProcessMitigationPolicy`; `MALLOC_ARENA_MAX` → none.

### 2.4 IPC protocol

Newline-delimited JSON over UNIX socket. Simple commands via `socat -T 1 - UNIX-CONNECT:mpv.sock`; fixed `request_id: 9001`; validates `.error == "success"`; caps reply 65,536 bytes (`radio-player:120-139`).

Commands used:

| Purpose | JSON / command |
|---|---|
| status batch | 10 × `{"command":["get_property",<name>],"request_id":1..10}`; names `pause`, `media-title`, `playlist-pos`, `playlist-count`, `volume`, `mute`, `audio-device`, `user-data/radio-atlas-failure`, `idle-active`, `user-data/radio-atlas-artwork` (`radio-player:204-215`) |
| volume | `set_property volume <0..100>` (`radio-player:295-298`) |
| mute | `cycle mute` (`radio-player:726-727`) |
| output | `set_property audio-device pipewire/<id>` or `auto` (`radio-player:424-427`) |
| quit | `quit` (`radio-player:343`) |
| stop | `script-message radio-atlas-toggle` / native fallbacks (`radio-player:703-724`) |
| playlist | `loadlist <path> replace`; script variant `script-message radio-atlas-loadlist <path>` |
| reload queue | `script-message radio-atlas-reload`, then `set_property pause false` (`radio-player:640-647`) |
| navigation | `script-message radio-atlas-next|previous`; fallback `playlist-next|prev force` (`radio-player:322-330`) |

Playlist load uses Python socket, 3 s timeout, checks `user-data/radio-atlas-load-ready`. If ready: send `radio-atlas-loadlist`; else legacy `loadlist <path> replace`. Waits for `client-message` `["radio-atlas-loaded", path, error]` (`radio-player:141-198`). Windows: named pipe or in-process command queue.

### 2.5 Status schema

`radio-player:200-289`; same fields from `radio-status.lua:84-105`.

```json
{
  "running": true,
  "stopped": false,
  "paused": false,
  "muted": false,
  "title": "",
  "playlistPosition": -1,
  "playlistCount": 0,
  "volume": 70,
  "output": "",
  "artwork": "",
  "loaded": false,
  "error": "",
  "errorDetail": "",
  "station": {"uuid":"","name":"","country":"","countryCode":"","latitude":null,"longitude":null}
}
```

Rules:

- `stopped`: no failure **and** mpv `idle-active`.
- `paused`: failure **or** mpv `pause`.
- `title`: `media-title`, cleaned, ≤512.
- `output`: `auto` → `""`; strip leading `pipewire/`; otherwise raw.
- `artwork`: only strings starting `file:///`.
- `loaded`: no failure, station UUID nonempty, previous status `loaded == true` with same UUID (`radio-player:265-270`).
- `station`: current queue row by position; UUID 64, name 160, country 100, code 2, lat/lon numbers.
- Stop response adds `canceledGeneration`, `stopGeneration = canceledGeneration + 1` (`radio-player:744-754`).

Status file capped 64 KiB; queue read capped 4 MiB (`radio-player:107-118`, `243-248`). Lua writes `<status>.pid.tmp` then rename (`radio-status.lua:74-82`).

### 2.6 Metadata / ICY

mpv exposes ICY `StreamTitle` as `media-title`; no direct ICY parsing in plugin. Lua cleans control chars, preserves UTF-8 boundaries (`radio-status.lua:17-28`). Panel splits `Artist - Title`, strips repeated station-name prefix, copies to clipboard (`RadioModel.js:641-656`; `RadioAtlas.qml:1012-1024`). MPRIS exposes raw `xesam:title`.

### 2.7 M3U / PLS

Plugin generates M3U only:

```
#EXTM3U
#EXTINF:-1,<name with CR/LF removed>
<url>
```

(`radio-player:534-548`). Each station is one playlist entry; queue is rotated so selected station is first (`radio-player:526-533`). mpv handles M3U/PLS. `--load-unsafe-playlists=no` blocks unsafe playlist protocols. Redirect playlists: status.lua removes extra inserted entries after the first, keeping one entry per station (`radio-status.lua:160-170`). Empty redirect playlist is a failure (`radio-status.lua:137-148`).

### 2.8 Volume / mute

- Saved volume 0–100, default 70; `--volume`, `--volume-max=100`.
- `volume` action validates `^0*(100|[0123456789]{1,2})$`; sets mpv, persists state, returns status (`radio-player:291-310`).
- `volume-up/down`: ±5, clamp 0–100 (`radio-player:365-375`).
- Mute: `cycle mute` (`radio-player:726-727`).
- Panel debounces writes 90 ms (`RadioAtlas.qml:1468-1471`); bar widget serializes writes with `submittedVolume` (`BarWidget.qml:63-78`, `114-139`); MPRIS serializes through one CLI process at a time (`radio-mpris:290-340`).

### 2.9 Output devices

`pactl -f json list sinks`, timeout 10 s, `--kill-after=1`, cap 4 MiB (`radio-player:377-402`). Accept sink names `^[A-Za-z0-9._:+-]{1,160}$`. Label = `description` or id, cleaned, ≤160. RAOP special label: `description + " · " + last 4 dot-separated segments` (`radio-player:389-397`).

Selection validates against live list unless empty; empty means `auto`; otherwise `pipewire/<sink>`; persists `state.output` (`radio-player:404-439`). Windows: `IMMDeviceEnumerator` + `MF_AUDIO_RENDERER_ATTRIBUTE_ENDPOINT_ID`, or `IAudioClient` endpoint id.

### 2.10 Failure detection

- Dead player: pid/start-time mismatch, missing socket → cleanup (`radio-player:36-58`).
- No status reply: fallback `running:false`, volume from saved state, `loaded:false` (`radio-player:223-240`).
- mpv end-file `eof`/`error`/empty redirect → `failure` `{position, entry_id, message, detail}`; message `"Stream disconnected"` if file had loaded, else `"Station could not be played"`; detail `"Station playlist is empty"` or mpv error ≤200 (`radio-status.lua:137-148`).
- Failure sets `user-data/radio-atlas-failure`; `paused` becomes true; hook `on_after_end_file` runs `stop keep-playlist` and blocks auto-advance (`radio-status.lua:153-159`).
- `idle` restores `playlist-current-pos` to failed position so Next/Previous still work (`radio-status.lua:173-179`).
- Expired session guard: on most actions, connect to mpv socket, read `SO_PEERCRED`, check `RLIMIT_AS` within 1 GiB and `RLIMIT_CORE == (0,0)`; otherwise terminate old player (`radio-player:670-700`).

### 2.11 Resource limits

| Limit | Value |
|---|---|
| mpv address space | 1 GiB (`radio-player:21`, `581`) |
| mpv core dump | 0 |
| mpv demuxer cache | 8 MiB forward, 2 MiB back |
| mpv cache seconds | 20 |
| network timeout | 30 s |
| IPC reply | 64 KiB |
| status JSON | 64 KiB |
| queue/results/world/selection JSON | 4 MiB |
| playlist rows | 500 |
| stop wait | 2 s + 1 s |
| helper timeout | 300 s max (`radio-run:17-18`) |
| helper stdout/stderr | 4 MiB / 64 KiB (`radio-run:53-54`) |

---

## 3. Proxy and sandbox

### 3.1 Proxy rules

`radio-proxy` is a threaded UNIX-stream HTTP proxy (`radio-proxy:275-295`). Limits: header 65,536 B, 32 active connections, 16 resolved endpoints, 200 diagnostics, request queue 32 (`radio-proxy:17-21`, `277`).

Request rules (`radio-proxy:152-235`):

- Only HTTP/1.0 and HTTP/1.1.
- Methods: `CONNECT`, `GET`, `HEAD`; others → 405.
- Authority: no userinfo, path, query, fragment; port 1–65,535.
- Strips `Proxy-Connection`, `Connection`, `Host`; adds `Host` and `Connection: close`.
- Header read: 16,384-byte chunks; >65,536 → 431.
- Non-HTTP absolute URL → 400.

Destination rules (`radio-proxy:100-133`):

- Resolve with `getaddrinfo(SOCK_STREAM)`; DNS failure/empty → 502.
- Dedupe `(family,address)`; >16 unique → 502.
- Reject if any of:
  - not `is_global` (unless `--allow-fake-ip` and IPv4 in `198.18.0.0/15`),
  - multicast, unspecified,
  - reserved unless NAT64 `64:ff9b::/96`,
  - site-local,
  - IPv6 embeds non-public IPv4: v4-mapped, 6to4, Teredo, NAT64 well-known, IPv4-compatible `::/96`,
  - `ip -j route get <ip>` says `type=local` or `dev=lo`.
- Rejection → 403. Route command failure/timeout 2 s → 502.
- Connect each candidate with 12 s timeout; all fail → 502 (`radio-proxy:136-149`).
- Relay: `select` 60 s idle timeout, 64 KiB chunks (`radio-proxy:236-246`).
- Fake-IP exception only skips global check for `198.18.0.0/15`; other checks still apply (`radio-proxy:25`, README:265-275).

Protects against SSRF to localhost/LAN/link-local, DNS answers mixing public/private, NAT64/Teredo/6to4 embedding, locally routed addresses. It does not inspect TLS content or HTTP body.

### 3.2 Sandbox

`radio-session:44-54`:

```
bwrap --unshare-net --unshare-pid --die-with-parent --cap-add CAP_NET_ADMIN
  --bind / / --dev-bind /dev /dev
  bash -c 'ip link set lo up; exec setpriv --inh-caps=-net_admin --ambient-caps=-net_admin ...'
```

Then `radio-sandbox` starts `socat TCP4-LISTEN:18765,bind=127.0.0.1,reuseaddr,fork,max-children=32 UNIX-CONNECT:proxy.sock`, exports `http_proxy/https_proxy/HTTP_PROXY/HTTPS_PROXY=http://127.0.0.1:18765`, clears `no_proxy/NO_PROXY`, waits ≤2 s (`radio-sandbox:19-36`).

Effect: mpv has only loopback; all stream traffic must pass the proxy. Filesystem and PID namespace are separated, but `/` is bind-mounted read-write; not a filesystem sandbox.

Windows: no network-namespace equivalent. **Not needed** for a local trusted taskbar app. If porting the SSRF guard, use `GetAddrInfoW` + reject non-global via `IN6_IS_ADDR_*`/`GetIpForwardTable2` for local routes; skip `bwrap`, `socat`, `fake-ip`.

---

## 4. `state.json`

Schema (`radio-state:22-36`):

```json
{
  "favorites": [ <station>, ... ],   // max 500
  "recent":    [ <station>, ... ],   // max 30
  "volume":    70,                   // number 0..100
  "output":    "",                   // ^[A-Za-z0-9._:+-]{0,160}$
  "allowFakeIp": false               // optional boolean
}
```

Defaults on first run: `{"favorites":[],"recent":[],"volume":70}` (`radio-state:38-42`). Missing `volume` reads as 70; missing `output` as `""`; missing `allowFakeIp` as false.

Behavior:

- `favorite <uuid> [selection]`: toggle; add prepends, removes duplicate, caps 500 (`radio-state:160-180`).
- `played <uuid> [selection]`: prepend, dedupe, cap 30 (`radio-state:181-183`).
- `volume`: integer 0–100, regex validated (`radio-state:111-124`).
- `output`: regex validated (`radio-state:126-139`).
- `get`: print current state.
- Invalid/oversized state → refuse overwrite, exit 4, print path (`radio-state:44-50`).
- Runtime arrays (`results.json`, `world.json`, `playlist.json`, `favorite-selection.json`) reset to `[]` when invalid (`radio-state:52-60`).
- Station lookup order: `playlist.json` → `results.json` → `world.json`; selection variant prepends `favorite-selection.json` or `history-selection.json`; final fallback favorites/recent (`radio-state:62-94`).

Write safety: mode-700 dir, `flock -x` on `state.lock`, `mktemp` in same dir, `jq` transform, revalidate full schema, atomic `mv` (`radio-state:16`, `96-108`). Scalar writes only check 4 MiB size, not full schema (`radio-state:111-139`). Windows: `CreateMutexW`/`LockFileEx` + `MoveFileExW(REPLACE_EXISTING|WRITE_THROUGH)`; validate before replace.

---

## 5. MPRIS and artwork

### 5.1 Bridge identity

`radio-mpris:25-28`, `601`:

- Bus name: `org.mpris.MediaPlayer2.mpv.radio_atlas.instance<PID>`.
- Object: `/org/mpris/MediaPlayer2`.
- Interfaces: `org.mpris.MediaPlayer2`, `org.mpris.MediaPlayer2.Player`, `org.freedesktop.DBus.Properties`.

### 5.2 Properties

`GetAll(Player)` (`radio-mpris:460-479`):

| Property | Value |
|---|---|
| `PlaybackStatus` | `Stopped` if idle or failure; else `Paused`/`Playing` |
| `Rate` | 1.0 |
| `Metadata` | only when not stopped: `mpris:trackid` `…/track/<max(position,0)>`, `xesam:title`, optional `mpris:artUrl` local file URI |
| `Volume` | mpv volume / 100 |
| `Position` | 0 always |
| `MinimumRate` / `MaximumRate` | 1.0 / 1.0 |
| `CanGoNext`, `CanGoPrevious`, `CanPlay`, `CanPause`, `CanControl` | true |
| `CanSeek` | false |

Root (`radio-mpris:488-496`): `CanQuit=false`, `CanRaise=false`, `HasTrackList=false`, `Identity="Radio Atlas"`, `DesktopEntry=""`, empty URI/mime arrays.

`Set`: `Rate=1` accepted; only `Volume` writable; 0..1, converts `round(v*100)` (`radio-mpris:498-508`). Invalid → `PropertyReadOnly` / `InvalidArgs`.

`PropertiesChanged` emitted only for changed keys (`radio-mpris:510-524`).

### 5.3 Methods

`radio-mpris:527-568`:

| Method | Behavior |
|---|---|
| `Pause(sender)` | If sender executable is `wireplumber`, marks device-loss recovery; sets pause true; recovery resumes when device returns |
| `Play` | Clears failure/stopped position; if idle, `playlist-play-index` at retained position; unpause |
| `PlayPause` | Toggle; idle → play; else script-message `radio-atlas-perform-toggle` |
| `Stop` | Takes `player.lock`, increments generation, records position, `stop keep-playlist`, clears failure |
| `Next` / `Previous` | Script-message `radio-atlas-next|previous` |
| `Seek` / `SetPosition` | No-op |
| `OpenUri` | `NotSupported` “Select a station in Radio Atlas” |
| `Raise` / `Quit` | No-op |

Device recovery: `audio-device-list` property change triggers `check_return`; if lost device reappears and player is still paused on same `pipewire/` device, retry in 200 ms; otherwise cancel (`radio-mpris:200-250`).

Volume writer: one CLI `radio-player volume <n>` at a time, `timeout --kill-after=1 20`; pending writes coalesced to latest (`radio-mpris:290-340`). Command reply timeout 2 s; IPC buffer cap 4 MiB (`radio-mpris:60-80`, `71`).

### 5.4 Artwork

`radio-mpris:340-425`:

- Queue `playlist.json`, stat stamp `(inode, mtime_ns, size)`; reload only on change; file ≤4 MiB, ≤500 rows.
- URL = queue row `favicon` at current position, only when active and position valid.
- Cache: `${XDG_CACHE_HOME:-~/.cache}/omarchy-radio-atlas/favicons/raster-v1/<sha256(url)>`.
- Download: `timeout --kill-after=1 40 radio-favicon <url> <target>`.
- Publish only on success, via mpv property `user-data/radio-atlas-artwork = file:///…`; then status changes.
- Reset on `start-file`; empty URI when stopped/invalid.
- Downloads independent of window; do not block controls.

### 5.5 Favicon pipeline

`radio-favicon:25-28`, `36-90`, `96-190`, `200-240`:

| Limit | Value |
|---|---|
| redirects | 3 (4 hops max), followed manually |
| max bytes | 1,048,576 |
| max dimension | 1024×1024 |
| timeout | 8 s (`curl` max-time; subprocess 10 s) |
| user agent | `Mozilla/5.0 RadioAtlas` |
| cache | target file; if existing valid image, re-sanitize and exit 0 |

Each hop: parse URL, HTTP/HTTPS only, no credentials, IDNA hostname, reject `%`/`\`/whitespace, port 1–65535, call `radio-proxy.public_endpoints` (same rules), then `curl` with `--resolve host:port:<validated ips>`, `--noproxy *`, `--proto =http,https`, `--max-filesize`, `-w '%{http_code} %{redirect_url}'`.

Image sanitizer:

- PNG: only IHDR/PLTE/tRNS/IDAT/IEND; critical unknown chunk → reject; ancillary chunks dropped; CRC checked; no APNG; bit depth/color validated; IEND must end file.
- JPEG: SOF0/1/2 only, 8-bit, 1/3/4 components, ≤64 scans; DQT/DHT/DRI/APP14(14-byte Adobe) kept; EXIF/ICC/comments/thumbnails dropped; must end with EOI.
- Anything else → reject.

Atomic write via temp + `os.replace`; failures return 1 with `radio-favicon: <error>`.

---

## 6. Bar widget

`BarWidget.qml:144-180`:

- Icon: `"\uf0ac"` (globe).
- Active: `playerRunning && !playerStopped && !playerPaused`.
- Tooltip:
  - stopped → `"Radio stopped"`
  - running → `(error ? error + ": " : paused ? "Radio paused: " : "Playing: ") + title + " · " + (muted ? "muted" : volume + "%")`
  - not running → `"Open Radio Atlas"`
- Left click: `omarchy-shell shell toggle akshar.radio-atlas`.
- Middle click: `omarchy-shell shell summon akshar.radio-atlas '{"action":"random"}'`.
- Right click:
  - if a `resume` action is running → run `stop`;
  - if stopped → `toggle`;
  - else running → `stop`, not running → `resume`.
  - Requires `playerStateReady`; ignored before first status.
- Wheel: ±5 volume, clamp 0–100; serialized writes; failed write reverts to reported volume (`BarWidget.qml:63-78`, `114-139`).

Status polling: no timer. `FileView` watches `${XDG_RUNTIME_DIR}/omarchy-radio-atlas/status.json`, `watchChanges: true`, `atomicWrites: true`, reload on change (`BarWidget.qml:81-87`). On load, runs `radio-player status`; success sets `statusReady` (`BarWidget.qml:90-142`). Parsing rejects non-string or >65,536 chars (`BarWidget.qml:34-52`). Panel does the same via its own `FileView` and initial status (`RadioAtlas.qml:949-955`, `1055-1061`, `1474-1477`).

`radio-window` is Hyprland-only: `hyprctl -j status` must report `configProvider == lua`; installs Lua window rule matching `initial_class "^org[.]quickshell$"`, `initial_title "^Radio Atlas$"`, float/center/size/no_anim/border 0; otherwise exits 2 (`radio-window:1-40`). Windows: `SetWindowPos` + DWM rounded corners; no window-rule helper.

Clipboard helper: `wl-paste --no-newline --type text [--primary]`, 4096 bytes, 2 s, kills process group (`radio-clipboard:12-44`). Search field uses it for Ctrl+V and middle-click primary paste, max 128 chars (`SearchField.qml:60-68`, `104-130`). Windows: `OpenClipboard` + `GetClipboardData(CF_UNICODETEXT)`.

---

## 7. Windows equivalents, ranked by footprint

| Component | Linux implementation | Windows replacement | Added size |
|---|---|---|---|
| HTTP/HTTPS + TLS | curl + system CA | **WinHTTP** (`WinHttpOpen/Connect/OpenRequest/ReceiveResponse`), `WINHTTP_ACCESS_TYPE_NO_PROXY`, SChannel TLS | 0 (system DLL) |
| JSON | jq | `serde_json` | +0.15–0.3 MB |
| Playback | mpv + IPC | **A. Media Foundation** (`IMFSourceReader`/`IMFMediaSession`, `MFCreateAudioRendererActivate` with `MF_AUDIO_RENDERER_ATTRIBUTE_ENDPOINT_ID`) or **B. libmpv DLL** (`libloading`) | A: 0 system DLL; B: +35–45 MB |
| ICY metadata | mpv `media-title` | MF does not reliably expose ICY; wrap HTTP in `IMFByteStream`, parse `Icy-MetaData`/`StreamTitle`; or use libmpv | ~100 lines, 0 |
| M3U/PLS | mpv | ~50-line parser (`#EXTINF`, `FileN=`, `TitleN=`) before handing URL to MF/libmpv | 0 |
| Volume/mute | mpv `volume`, `cycle mute`; `pactl` | `IAudioEndpointVolume` (system volume) or software gain in mixer; per-app mute via `ISimpleAudioVolume` | 0 |
| Outputs | `pactl list sinks` + `pipewire/<name>` | `IMMDeviceEnumerator::EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)`; set MF endpoint id | 0 |
| Media controls | MPRIS D-Bus + python-dbus | **SMTC** `Windows.Media.SystemMediaTransportControls` (`DisplayUpdater`, `MusicProperties`, `Thumbnail`) | 0 |
| Artwork | curl + custom PNG/JPEG sanitizer | **WinHTTP + WIC** (`IWICImagingFactory`, `CreateDecoderFromStream`, `GetSize`, re-encode PNG); enforce 1 MiB / 1024 px before decode | 0 |
| State | JSON + flock + atomic mv | same schema in `%LOCALAPPDATA%\RadioAtlas\state.json`; `LockFileEx` + `MoveFileExW(REPLACE_EXISTING|WRITE_THROUGH)`; single-instance mutex | 0 |
| Status/IPC | `status.json` + FileView watch | in-process shared struct + condition variable; if popup is a second process, named pipe (`CreateNamedPipe`) | 0 |
| Sandbox/proxy | bwrap netns + socat + Python proxy | none; optional URL scheme allowlist + `GetAddrInfoW` private-IP rejection | 0; drop ~300 lines |
| Clipboard | `wl-paste` | `OpenClipboard`/`GetClipboardData(CF_UNICODETEXT)` | 0 |
| Window rule | `hyprctl eval` Lua | `SetWindowPos`, `DwmSetWindowAttribute`; taskbar widget via layered `WS_EX_LAYERED|WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE` + `UpdateLayeredWindow` | 0 |
| Process supervision | `radio-run`, `prlimit`, `pdeathsig` | job object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `ProcessMemoryLimit`; no helper needed if in-process | 0 |
| Favicon cache | SHA-256 filename under `raster-v1` | same; `CryptHashCertificate`/`BCryptHash` or `sha2` crate | 0 / +0.05 MB |
| Globe rendering | QML/Qt | GDI/Direct2D + precomputed Natural Earth polygons; not part of backend | 0 |

Ranking:

1. **Win32/WinRT system APIs + `windows` crate**: smallest; exe stays ~0.3–0.8 MB. Recommended: WinHTTP, WIC, WASAPI/MF, SMTC, GDI.
2. **serde_json**: only unavoidable small dependency if not using `Windows.Data.Json` (WinRT, 0 added but awkward).
3. **libmpv DLL**: +35–45 MB; buys exact mpv behavior (ICY, M3U/PLS, redirects, codecs). Pragmatic if playback correctness beats exe size.
4. **mpv.exe child**: exe stays tiny but ships ~50 MB and needs IPC; worse than DLL for a taskbar app.
5. **Qt/WebView/Electron**: reject; violates tiny-exe goal.

Recommendation: single in-process Win32 app. WinHTTP + serde_json + MF/WASAPI + SMTC + WIC. Drop proxy, bwrap, socat, MPRIS, file-based status, `radio-run`. Keep exact API params, caps, state schema, retry/TTL, and progressive expansion semantics.

Blocker note: `local://atlas-backend.md` was not written because no write tool is available in this session; the Markdown above is the complete deliverable.