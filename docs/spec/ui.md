# Radio Atlas 0.2.0 — UI / behavior spec

Scope: `RadioAtlas.qml`, `SearchField.qml`, `RadioProcess.qml`, `manifest.json`, `radio-window`, `radio-run`, plus called helpers `radio-fetch`, `radio-player`, `radio-state`, `radio-clipboard`. References use `path:line`.

## 1. File map

| File | Holds |
|---|---|
| `RadioAtlas.qml:13-215` | state properties, sizing, theme, help copy |
| `RadioAtlas.qml:217-913` | all state transitions and commands |
| `RadioAtlas.qml:914-1011` | `FileView` sources/watchers |
| `RadioAtlas.qml:1013-1483` | copy timer, `RadioProcess` wrappers, timers, init |
| `RadioAtlas.qml:1486-2662` | window, card, header, globe, sidebar, list, player, output menu, help |
| `SearchField.qml:1-151` | custom plain-text search field, paste helper |
| `RadioProcess.qml:1-59` | bounded subprocess wrapper |
| `manifest.json:1-34` | plugin identity/entry points/bar metadata |
| `radio-window:1-43` | Hyprland floating-window rule installer |
| `radio-run:1-136` | timeout/output/process-group guardian |
| `radio-fetch:1-464` | Radio Browser HTTP/cache/search |
| `radio-player:1-763` | mpv control, status JSON, outputs |
| `radio-state:1-195` | favorites/recent/volume/output persistence |
| `radio-clipboard:1-83` | 4 KiB / 2 s Wayland clipboard read |

---

## 2. Window, layout, responsive rules

### 2.1 Window sizing

`FloatingWindow` title `"Radio Atlas"`; starts hidden; `implicitWidth/Height` = preferred size; `color` = theme menu background (`RadioAtlas.qml:1486-1493`).

Preferred size (`RadioAtlas.qml:152-163`):

```text
no screen: 1180 × 760 (Style.space applied)
screen:
  width  = min(space(1180), screen.width  − max(space(60), reserved.left + reserved.right + space(40)))
  height = min(space(760),  screen.height − max(space(80), reserved.top + reserved.bottom + space(40)))
  each dimension clamped to >= 1
```

`reserved` is Hyprland `lastIpcObject.reserved = [left, top, right, bottom]` (`RadioAtlas.qml:157-160`). `windowScreen` uses `panel.screen` once the backing window is visible; otherwise focused monitor matched by name (`RadioAtlas.qml:146-151`).

Minimum size (`RadioAtlas.qml:1492`):

```text
min(space(800), preferredWidth) × min(space(560), preferredHeight)
```

Window rule script (`radio-window:2-43`):

- Args must be digits, else stderr `usage: radio-window WIDTH HEIGHT`, exit 2 (`radio-window:7-10`).
- Requires `hyprctl -j status | jq -r '.configProvider'` == `lua`; otherwise exit 2 (`radio-window:12`).
- Replaces prior rule/handler, creates Lua rule:
  - name `radio-atlas-plugin`
  - match `initial_class = "^org[.]quickshell$"`, `initial_title = "^Radio Atlas$"`
  - `float = true`, `center = true`, `size = { WIDTH, HEIGHT }`, `no_anim = true`, `border_size = 0` (`radio-window:24-35`).
- `hyprctl eval` must return exactly `ok`; otherwise stderr and exit 1 (`radio-window:38-42`).

QML setup flow (`RadioAtlas.qml:228-259`, `RadioAtlas.qml:1033-1052`):

1. `Component.onCompleted` calls `registerWindowSetup()`.
2. `open(payload)` stores payload, refreshes monitors, runs setup with current preferred dimensions.
3. If setup exits `0` or `2`, continue; exit `2` means no Lua rules, accepted fallback.
4. Other exit codes: warn, `dismiss()`, no retry.
5. If rule dimensions differ from current preferred size, rerun setup instead of opening.
6. Consume payload and `openWindow()`.

Reveal: `HyprlandWindow.opacity` is `0` until `windowFrameReady`; a 50 ms timer sets it only when panel and backing window are visible (`RadioAtlas.qml:1494`, `1459-1465`, `280-283`). Any panel visible/backing/size change restarts the timer, but once ready it does nothing. Window rule `no_anim` handles open animation; there is no opacity animation in QML.

Expected sizes verified by tests (`tests/window-sizing.test.mjs`):

| Monitor | Preferred |
|---|---|
| 1920×1080 @1× | 1180×760 |
| 2256×1504 @2× | 1068×672 |
| 1920×1080 @2× | 900×460 |
| 1920×1080 @1.5× | 1180×640 |
| 640×512 @1× | 580×432 |
| portrait 1920×1080 rotated @2× | 480×760 |
| reserved top 90/bottom 50 | 1068×572 |
| reserved left 100/right 50/top 26 | 938×672 |

`Style.space(n)` and `Style.spacing.*` are shell constants, not in this repo. Tests set `Style.fontBaseSize = 12`, `spacingScale = 1`, `spacingScaleWithFont = true` (`tests/window-sizing.test.mjs` init). Exact multipliers are external.

### 2.2 Layout regions

Root children (`RadioAtlas.qml:1504-2662`):

| Region | Anchors / size | Notes |
|---|---|---|
| `card` | fills panel | `BorderSurface`, background, 1 px `faint` border, `Style.cornerRadius` (`1504-1509`); theme `menu.border` deliberately unused |
| `header` | top, full width, height `headerHeight`; z 2 | title left, search, random, help, close; 1 px `faint` divider at bottom (`1595-1683`) |
| `body` | header.bottom → parent.bottom; z 2 | hidden when `helpVisible` (`1692-1698`) |
| `mapPane` | left, top→bottom, right = `sidebar.left` | contains globe + overlays (`1701-1706`) |
| `globe` | fills mapPane with `edgeInset` margins | `Globe.qml`, all four sides equal (`1708-1731`) |
| `zoomControls` | right `overlaySideInset`, bottom above `signalCount`; 34×69 scaled | two 34 px buttons + 1 px divider (`1734-1821`) |
| `mapHint` | bottom-left, right of it bounded by `signalCount.left` | errors or instruction; elide (`1824-1844`) |
| `signalCount` | bottom-right | `N signals`; caption/dim (`1852-1863`) |
| 1 px divider | sidebar.left, full height | `faint` (`1865-1870`) |
| `sidebar` | right, width `sidebarWidth` | tabs + list + player (`1874-2533`) |
| `tabs` | top of sidebar, height `controlHeight + edgeInset*2` | World / Favorites / Recent + 1 px divider + 2 px active marker (`1881-1944`) |
| `stationList` | tabs.bottom → playerPanel.top | `ListView`, `cacheBuffer: 500`, rows 64 scaled px, scrollbar (`1948-2117`) |
| `playerPanel` | bottom of sidebar, full width | tint 4% foreground, 1 px 20% divider top (`2120-2130`) |
| `outputMenu` | floating above output button, z 3 | opens upward (`2432-2530`) |
| `controlsPane` | header.bottom → bottom, full width | help page, `Flickable`, scrollbar, z 2 (`2539-2621`) |

Header geometry (`RadioAtlas.qml:171-183`):

```text
edgeInset        = Style.spacing.md
overlayInset     = edgeInset * 2
overlaySideInset = overlayInset + round(caption font descent)
headerHeight     = ceil(max(search, random, help, close implicitHeight)) + edgeInset*2
search width     = min(space(330), card.width * 0.32)
sidebarWidth     = min(card.width,
                     max(tabRow.implicitWidth + edgeInset*2,
                         min(space(390), card.width * 0.39)))
```

Header order right-to-left: close (right edge `edgeInset`), help (`xs` gap), random (`xs` gap), search (`sm` gap), title (right edge `searchField.left − sm`). Title is `"RADIO ATLAS"`, `Style.font.menuFamily`, heading, bold, elided (`1595-1679`).

Sidebar tabs: active marker is always visible; `x = tabRow.x + tab.x`, width = tab width, 2 px accent at bottom; active tab selected by `mode`, and `worldTab` is fallback for country/search/random (`1927-1943`).

Station row (`1986-2117`):

- height `space(64)`.
- background: playing UUID → `Style.selectedFillFor`; hover → `Style.hoverFillFor`; else transparent.
- playing name bold; 2 px accent left bar if playing or keyboard-selected.
- 1 px accent outline when keyboard-selected, not playing, not hovered.
- 1 px `faint` bottom divider.
- name top margin `space(10)`, details bottom margin `space(9)`, both elide before favorite button.
- favorite button right, `edgeInset` margin, icon `\uf005` / `\uf006`, colored `favoriteColor` when favorite.
- row click area stops at favorite button’s left edge; click selects, plays, focuses `keyCatcher`.
- hover selects only when pointer x < row selection width, pointer actually moved, and selection differs or keyboard highlight visible (`1959-1978`).

Player panel (`2120-2429`):

```text
height = max(space(126),
  max(logo.visible ? logo.height : 0,
      nowPlaying.height
      + (trackLine.visible ? ceil(trackLine.font.pixelSize*1.4) + spacing.xxs : 0)
      + playerStatus.height
      + spacing.xs)
  + playerControls.implicitHeight
  + edgeInset*3
  + spacing.md)
```

- Logo: 38×38 scaled, rounded, transparent; visible only running, not stopped, `Image.Ready`; async cached 2× sourceSize (`2140-2164`).
- `nowPlaying`: left after logo with `md` gap, top `edgeInset*2`, right before playing favorite; text fallback `"Unknown station"` or `"Nothing playing"` (`2167-2184`).
- `trackLine`: under nowPlaying, `bodySmall`, `title · artist` or title; click copies track; tooltip `Copy:` / `Copied:` (`2187-2220`).
- `playerStatus`: under track or nowPlaying; error → urgent; else stopped/paused/live + queue count (`2223-2240`).
- Playing favorite: top-right, visible running and UUID nonempty (`2243-2261`).
- Controls `GridLayout` bottom, margins `edgeInset`, `columnSpacing = xs + md`, `rowSpacing = xs` (`2263-2275`).
  - transport Row left/bottom: Previous, Play/Pause, Next, Stop; fixed icon widths from hidden metric buttons.
  - output RowLayout fill width right/bottom: mute, volume slider, output button.
  - columns = `1` when `width < transport.implicitWidth + output.implicitWidth − volume.preferredWidth + volume.minimumWidth + columnSpacing`, else `2` (`2268-2270`).
- Volume slider: min `knobSize*2`, preferred `space(116)`, range 0–100, step 1, integer; right-click mutes; floating percentage above thumb when slider/mute hot (`2372-2405`).

Output menu (`2432-2530`):

```text
width  = min(space(300), parent.width − spacing.md*2)
height = outputMenuColumn.implicitHeight + spacing.md*2
x      = max(sm, min(parent.width − width − sm, buttonCenterX − width/2))
y      = buttonTop − height − xs
list.height = min(contentHeight, space(320),
                  max(0, buttonTop − xs − sm − md*2 − title.height − column.spacing))
```

- full-sidebar MouseArea below menu closes it on outside click.
- title `"AUDIO OUTPUT"`; list rows are left-aligned Buttons; selected if id matches `playerOutput`; active focus sets current index and scrolls into view.
- empty-state text only after load finishes and `audioOutputs` is empty; default row remains.

Help pane (`2539-2621`):

- replaces `body`; header remains.
- `contentWidth = width`; `contentHeight = max(height, content.height + panelPadding*2)`.
- column centered; `width = min(parent.width − panelPadding*2, space(920))`; `y = max(panelPadding, (pane.height − content.height)/2)`; spacing `space(24)`.
- heading `"CONTROLS"`; grid columns `2` when width ≥ `space(640)`, else `1`; columnSpacing `space(72)`, rowSpacing `space(24)`.
- section title height `space(36)`; each control row height `space(38)`; input column widths 112 and 124; 1 px divider each row.
- section data is `controlSections` (`RadioAtlas.qml:184-215`).

No other width breakpoints exist. Sidebar never collapses; the map shrinks. Help scrolls vertically when short.

### 2.3 Globe region behavior (subcomponent, needed for layout/port)

`Globe.qml`:

- center `lat 18, lon -20`; scale 1; min 0.72, max 24 (`Globe.qml:14-18`).
- wheel factor `exp(angleDelta.y / 720)`; clamp scale (`808-820`).
- zoom buttons factor 1.5; 180 ms `OutCubic` animation (`176-201`).
- drag sensitivity `0.22` longitude, `0.18` latitude per scale; latitude clamp ±78 (`107-112`).
- kinetic launch floor 120 px/s, max 2400, deceleration 1800, max frame 0.1 s, sample age 100 ms (`23-27`).
- station hit radius 12 px; projection radius `0.44 * min(w,h) * scale`; cull z < 0 (`11`, `386-396`).
- click: station under pointer wins; else unproject and country hit; ignore code `"-99"` (`561-582`).
- hover/landing tooltip max width 280, 14 px offset from signal, 8 px screen margin; strings `"Landed near · "`, `" · approximate location"`, `"approximate location"` (`860-910`).
- Canvas 2D cooperative rendering (`634-651`).

Linux-specific: QML Canvas + kinetic globe is the largest porting cost. Windows equivalent: GDI+ or Direct2D offscreen bitmap with own orthographic projection; reuse `RadioModel.js` math directly.

---

## 3. State model

### 3.1 Catalog / mode / selection

| Property | Init | Meaning |
|---|---|---|
| `opened` | false | logical open state |
| `countries` | [] | GeoJSON features from `assets/countries.json` |
| `countryNames` | parsed `assets/country-search.json` | lowercase alias → 2-letter code |
| `worldStations` | [] | session world catalog, max 5000 |
| `results` | [] | current remote list |
| `favorites` | [] | saved favorites |
| `recent` | [] | listening history |
| `mode` | `"world"` | `world/favorites/recent/search/country/random` |
| `activeCountryCode/Name` | `""` | country highlight/filter |
| `browsedCountryCode` | `""` | country being browsed |
| `countryCacheLoaded` | false | valid per-country cache applied |
| `helpVisible` | false | help page replaces body |
| `selectedIndex` | -1 | list selection |
| `selectedStation` | null | selected station object |
| `keyboardSelectionVisible` | false | draw outline for keyboard selection |
| `fetching` | false | remote fetch running |
| `randomPlaybackPending` | false | random fetch should auto-play |
| `randomPlayGeneration` | `"0"` | generation captured for random request |
| `fetchAction/Value` | `""` | active fetch identity |
| `pendingFetchAction/Value` | `""` | latest queued fetch |
| `fetchError` | `""` | remote error |
| `fetchOutput/fetchStderr` | `""` | collectors; stderr never rendered |
| `worldExpandOutput` | `""` | expansion collector |
| `worldStationLimit` | 5000 | hard catalog cap |
| `worldExpansionMisses` | 0 | consecutive no-add attempts |

`displayStations` (`RadioAtlas.qml:114-117`): favorites mode → `favorites`; recent → `recent`; otherwise `results`.

`currentGeoStations` (`RadioAtlas.qml:118-119`): `mergeGeoStations(worldStations, displayStations, countries)`, max 5500; stations missing lat/lon get deterministic country point, flagged `estimatedLocation` (`RadioModel.js:461-481`, `337-384`).

`remoteMode` true unless favorites/recent (`RadioAtlas.qml:126`). `lightTheme` true when `0.2126*r + 0.7152*g + 0.0722*b > 0.5` (`127-128`).

On `mode` change away from `"random"`, `randomPlaybackPending` is cleared; entering random does not clear it (`RadioAtlas.qml:33-34`).

### 3.2 Playback

| Property | Init | Meaning |
|---|---|---|
| `playerRunning` | false | mpv alive |
| `playerPaused` | false | paused |
| `playerStopped` | false | mpv idle, no failure |
| `streamError` | `""` | sanitized player failure message |
| `playerMuted` | false | mute |
| `playerVolume` | 70 | optimistic UI volume |
| `reportedVolume` | 70 | last status volume |
| `pendingVolume` | -1 | unsent volume, -1 = none |
| `playerTitle` | `""` | media title |
| `playerOutput` | `""` | selected sink ID; empty = default |
| `audioOutputs` | [] | `{id,label}` choices |
| `outputsError` | `""` | output enumeration error |
| `outputMenuOpen` | false | menu |
| `playingStation` | null | station object from status |
| `playingStationUuid` | `""` | UUID only while running |
| `recordedStationUuid` | `""` | prevents duplicate history |
| `lastRandomUuid` | `""` | exclusion for next random |
| `playCancellationRequested` | false | stop pressed during preparing |
| `activePlayGeneration` | `"0"` | generation of current play |
| `localStopStatusPending` | false | stop command awaiting status |
| `pendingPlayStation/Scope/Stations/Generation` | null/`""`/[]/`""` | latest deferred play |
| `statusReady` | false | status file may be read |
| `playPreparing` (readonly) | play process running with action `play` | |
| `playerActionBusy` (readonly) | play or stop process running | |
| `playlistPosition/Count` | -1/0 | queue position/count |
| `playerError` | `""` | user-visible player error |
| `playingLogoPath` | `""` | `file:///` artwork |
| `playingTrackParts` | derived | `{artist,title}` |

UI `outputChoices` = `"System default"` row `{id:"",label:"System default"}` + `audioOutputs` (`RadioAtlas.qml:71-76`).

### 3.3 Local/UI/error

| Property | Init | Meaning |
|---|---|---|
| `localError` | `""` | favorites/history/state error |
| `localReloadPending` | false | reload state when idle |
| `pendingFavoriteRequests` | [] | serialized favorite queue |
| `pendingRecentRequest` | null | serialized history request |
| `trackCopied` | false | copy feedback |
| `windowFrameReady` | false | reveal |
| `pendingOpenPayload` | `""` | payload until rule ready |
| `shell`, `manifest` | null | host shell objects |
| `omarchyPath` | env | declared, unused |
| `border` | `menu.border` | declared, unused |

### 3.4 Open / close transitions

`openWindow(payloadJson)` (`RadioAtlas.qml:240-259`):

1. Parse payload; invalid/null → `{}`.
2. `opened = true`; `worldExpansionMisses = 0`.
3. If hidden: `windowFrameReady=false`, stop reveal timer.
4. `panel.visible = true`; clear `fetchError`; `loadState()`.
5. If `payload.action === "random"`:
   - if no world stations, `showWorld()`;
   - `tuneRandom()`.
   Else if no world stations, `showWorld()`.
6. `scheduleWorldExpansion(800)`; focus `keyCatcher`.

`close()` (`261-273`): clear payload, hide help/output menu, stop globe kinetic, `opened=false`, `windowFrameReady=false`, stop reveal, hide panel, stop expansion timer/process. Does not stop fetch, player, mode, or catalog. Because fetch is not canceled, a random fetch that completes after close can still auto-play.

`dismiss()` (`274-279`): `close()` then `shell.hide(manifest.id || "akshar.radio-atlas")`.

Panel hidden while `opened` → `dismiss()` (`1496-1499`). Hyprland `openwindow` with class `org.omarchy.screensaver` while open → `dismiss()`; `configreloaded` → rerun window setup after 100 ms (`285-302`, `1451-1456`).

### 3.5 Mode transitions

`showWorld(refresh)` (`411-420`): stop search debounce; cancel pending fetch; clear search text; restore playing-country highlight; clear fetch/local errors; set mode `world` with current `worldStations`; if `refresh !== false`, fetch world.

`showFavorites()` (`422-431`) / `showRecent()` (`433-442`): stop debounce; cancel pending fetch; clear search; set mode; restore playing country; clear errors; select first row or -1.

`previewSearch(text)` (`444-454`): trim; empty → `showWorld()` and return false; otherwise restore playing country, clear fetch error, set mode `search` with local matches from `worldStations` (limit 150, country aliases).

`search(text)` (`456-460`): run preview; if nonempty, start remote search immediately.

`browseCountry(code,name)` (`462-490`):
- uppercase; require `^[A-Z]{2}$`.
- resolve missing name from `countries` properties.
- stop debounce; cancel pending fetch.
- if mode differs or code differs → `countryCacheLoaded=false`.
- set `browsedCountryCode`; take cached stations from `worldStations`; prioritize them in world catalog; set mode `country`; set active country; clear fetch error; set search text to country name; start country fetch; focus keyboard.

`applyCountryStations(code,stations)` (`492-498`): only if mode/code match; merge current results + fetched (max 500); prioritize into world (max 5000); set list preserving selection.

`applyCountryCache(raw)` (`500-517`): max 4,194,304 chars; array; max 25; every row `countryCode === browsedCountryCode`; then `countryCacheLoaded=true` and apply. Errors only console.

`tuneRandom()` (`519-528`): stop debounce; cancel pending fetch; clear search; mode `random` with empty list; restore playing country; clear fetch error; capture `playerGeneration()`; fetch random with exclusions.

`randomExclusions()` (`530-546`): playing UUID, last random UUID, recent UUIDs while output length < 32; valid `^[0-9A-Fa-f-]{20,64}$`; dedupe; comma join.

`playlistScope()` (`559-564`): world→`world`, favorites→`favorites`, recent→`recent`, everything else→`results`.

`setStationList(nextMode,stations,preserveSelection)` (`353-360`): optionally retain selected UUID and keyboard flag; sets mode; stores `results` unless favorites/recent; selects preserved UUID or first row/ -1.

`setSelection(index,fromKeyboard)` (`332-344`): clamps; sets keyboard flag only when argument true; updates list `currentIndex` and scrolls to `Contain`.

`moveSelection(delta)` (`346-351`): no rows → return; if -1 select first/last by direction; else wrap; keyboard flag true; focus `keyCatcher`.

### 3.6 Catalog fetching

`startFetch(action,value)` (`387-409`):

- `action==="random"` sets `randomPlaybackPending=true`.
- If process busy:
  - same action/value → cancel queued fetch and return (does not stop current);
  - same queued action/value → return;
  - else replace queued action/value, set `fetching=true`, return.
- Else set `fetching=true`, identity, clear errors/outputs, command `[fetchPath, action, value?]`, run.

Fetch completion (`RadioAtlas.qml:1063-1152`):

1. Capture/reset stdout.
2. Exit 0 + valid JSON array → stations; else null.
3. Any `world` response merges into `worldStations` with duplicate replacement, cap 5000; then schedule expansion 1200 ms.
4. If queued fetch exists: clear queue, `fetching=false`; next tick revalidate identity:
   - mode must equal queued action;
   - random must still be pending and generation valid unless local stop status pending;
   - search text must equal queued value;
   - country code must equal queued value;
   then start queued fetch (random recomputes exclusions).
5. Else compute `playRandom`; clear random pending if action random; `fetching=false`; reject stale mode/value.
6. Nonzero exit: if current list nonempty → `"Showing cached stations · Radio Browser is unavailable"`, else `"Radio Browser is unavailable. Try again shortly."`.
7. Parse failure → `"Station data was not valid"`.
8. Success:
   - world → list from merged world, preserve selection;
   - country → apply fetched only if `!countryCacheLoaded`; always reload cache file;
   - search → list results, preserve selection;
   - random → list results; if rows and `playRandom`, set `lastRandomUuid` to first UUID and play selected with captured generation.

World expansion (`362-367`, `1155-1195`, timer `1439-1449`):

- allowed only opened, nonempty catalog, `<5000`, `<3 misses`.
- timer command `[fetchPath, "world-more"]`; default 1600 ms, minimum 500.
- exit: if closed, stop; else `misses++`.
- failure/empty/invalid → retry 30,000 ms.
- merge; if added 0 → retry 10,000 ms.
- added >0 → reset misses, set catalog, update world list preserving selection, retry 1600 ms.
- 3 consecutive no-add/failure attempts stops until reopen.

Country cache watcher (`937-947`): path only while `mode==="country"` and code set; watches file changes; reload → `applyCountryCache`.

### 3.7 Playback transitions

`playSelected(generation)` (`566-569`): selected station → `playStation(selectedStation, playlistScope(), displayStations, generation)`.

`playStation(station,scope,stations,generation)` (`583-613`):

1. Ignore null.
2. Generation defaults to `playerGeneration()`.
3. If `playerActionBusy`, store the latest pending play (station/scope/copied station array/generation) and return.
4. If requested generation differs from current file → drop.
5. Cancel pending.
6. If scope `world` or `results`: build `stationWindow(stations, uuid, 500)`; write `play-selection.json` (max 500 rows, max 4 MiB UTF-8); failure → `playerError="Could not prepare this station"` and return. Change player scope to `"selection"`.
7. Clear cancellation; `activePlayGeneration=requested`; highlight station/country and focus globe; clear player error; run `[playerPath, "play", uuid, playerScope]`.

`stationWindow` (`RadioModel.js:578-593`): rotate rows so selected station is near middle, start with max 500, halve until JSON + newline ≤ 4,194,304 bytes.

`playPendingStation()` (`615-624`): ignore if none/busy; take and clear pending; drop if generation changed; play.

`playerAction(action)` (`626-634`): ignore busy; clear player error; run `[playerPath, action]`.

`stopPlayer()` (`636-647`):

- clear `randomPlaybackPending`; cancel pending play.
- if stop already running or cancellation requested → return.
- if play process running and not `playPreparing` → return.
- if play preparing → `playCancellationRequested=true`.
- clear error; `localStopStatusPending=true`; run `[playerPath, "stop"]`.

`applyPlayerState(raw)` (`649-702`):

- reject non-string / >65,536 chars.
- parse; capture previous UUID and `playbackWasStopped = !running || stopped`.
- station only if object with nonempty UUID.
- strict booleans for running/paused/stopped.
- artwork only running, not stopped, `file:///` prefix.
- if was playing and now not running/stopped, and not local stop pending: generation checks clear stale random/pending play and set cancellation if preparing.
- `streamError` sanitized (`\r\n\t`→space), max 200.
- muted strict.
- output must match `^[A-Za-z0-9._:+-]{0,160}$`; else empty.
- volume default 70, rounded, clamp 0–100; update UI only if no pending volume.
- title from `state.title` or station name; sanitize newlines/tabs; max 512.
- playlist position default -1; count default 0.
- `playingChanged = running && uuid && uuid !== previous`.
- set station; `playingStationUuid` only if running.
- clear `"Player status is unavailable"`; clear recorded UUID when not running.
- if changed and UUID found in current list → select it.
- if changed → highlight station/country + focus globe.
- if `state.loaded===true` and UUID differs from recorded → record history once.
- parse error → `playerError="Player status is unavailable"`.

Player process completion (`1303-1329`): a play is considered canceled if cancellation requested or active generation differs; on nonzero and not canceled set `"Could not play this station"` for play else `"Player action failed"`; exit 0 sets status ready; always schedule pending play.

Stop completion (`1331-1362`): nonzero → `"Could not stop the player"`; success applies returned status first, sets status ready. Reads `canceledGeneration`/`stopGeneration`; moves pending play/random generation to current generation if equal to canceled one; otherwise cancels stale; clears `localStopStatusPending`; schedules pending play.

Volume (`704-727`, process `1198-1233`): set clamps/rounds, updates both volume fields, clears error, restarts 90 ms timer. Flush skips while stop running (retries) or another volume process runs; sends `[playerPath,"volume",N]`. Success resets pending to reported volume or flushes newest; failure resets to reported or flushes newest and sets `"Could not change volume"`.

Outputs (`729-781`, processes `1235-1301`):

- refresh guarded, clears error, runs `[playerPath,"outputs"]`.
- success parses `document.outputs`; filters IDs `^[A-Za-z0-9._:+-]{1,160}$`; maps label or id, sanitizes, max 160.
- failure/invalid → `"Audio outputs are unavailable"` and empty list.
- selection runs `[playerPath,"output", sink]` or `[playerPath,"output"]`; success closes menu and status ready; failure sets `"Could not change audio output"`.
- `setAudioOutputs` preserves focused row ID; if gone, focuses output button.
- toggle: open + refresh, or close.

Favorites/history/saved state (`783-903`, processes `1364-1429`):

- `loadState` runs `[statePath,"get"]`; if busy sets reload pending.
- `applyLocalState` accepts arrays only; parse failure → `"Saved stations could not be loaded"`.
- favorite toggle appends request; if remote mode and station in current list, snapshot that row; else if playing UUID, read queue snapshot; run `[statePath,"favorite",uuid]` and append `"selection"` when a row snapshot was written.
- favorite snapshot write failure → `"Favorite could not be updated"`.
- after each state process, pending favorites continue; otherwise reload pending.
- history records only when `state.loaded` and UUID differs; snapshot from queue; runs `[statePath,"played",uuid]` + `"selection"` if snapshot written.
- favorite failure does not overwrite a history error, and vice versa; successful mutation clears its own error.
- state reload calls `refreshLocalSelection()` in favorites/recent, preserving selected or playing UUID, else clamped selected index.

### 3.8 Error state priority

- Map hint / empty text: `fetchError || localError` (`1824-1844`, `2092-2107`).
- Empty state precedence: fetch error, local error, mode-specific empty text (`905-914`).
- Player status: `playerError`, then `streamError + ". Play to retry, or Next."`, then running/stopped/paused/live (`2223-2240`).
- Outputs empty text: `outputsError || "No other audio outputs found"` (`2520-2530`).

Error strings are in §7. Colors are `urgent` for errors, `dim` otherwise.

---

## 4. User interactions

### 4.1 Keyboard

Handler is on `card`, `Keys.priority: Keys.AfterItem`, so focused child controls get keys first (`1504-1513`). Focus target is `keyCatcher` (`1588-1592`).

Precedence (`1514-1580`):

1. Output menu open + Escape → close menu, focus catcher.
2. Search field focused:
   - Escape with text → clear text + `showWorld()`;
   - Escape without text → focus catcher;
   - all other keys return to search field.
3. Help visible:
   - Escape or `?` → toggle help;
   - all other keys return.
4. Normal mode:

| Key | Behavior |
|---|---|
| Escape | `dismiss()` |
| `?`, Question key, or Shift+`/` | toggle help |
| `/` | focus search + select all |
| Up / Down | `moveSelection(-1/1)` |
| Return / Enter | play selected |
| Space | if running, `playerAction("toggle")`; else play selected |
| `R` | `tuneRandom()` |
| `+` / `=` | volume +5 |
| `-` | volume −5 |
| `M` | `playerAction("mute")` |
| `F` | favorite selected, only if selected exists |

Search field (`SearchField.qml`):

- Standard paste shortcut intercepted → external `radio-clipboard`; never native paste.
- Enter/Return emits `accepted()` only when not composing with IME.
- Tab/Shift+Tab moves focus chain.
- Printable insert exceeding remaining `maximumLength` is rejected before undo history.
- Text overflow or IME commit >128 → `undo()` if possible.
- Newline/tab/U+2028/U+2029 replaced with space; sliced to 128.
- Middle click positions cursor and pastes primary selection; right click only focuses.
- Drag/drop is rejected (`DropArea` sets `drag.accepted=false`).
- Tab key uses `nextItemInFocusChain`.

Tab/Shift+Tab across controls is native Qt focus traversal; tests verify tabs activate with Enter/Space and arrows move to list (`tests/keyboard.test.mjs`).

### 4.2 Mouse

| Target | Action |
|---|---|
| Card blank area | focus `keyCatcher` |
| Header random | `tuneRandom()` |
| Header `?` | toggle help |
| Header close | `dismiss()` |
| Search | edit; placeholder; selection; middle paste |
| Globe | drag/flick rotate; wheel zoom; click signal play; click country browse |
| Globe zoom +/− | zoom 1.5×; disabled at limits with 0.4 opacity |
| Tab World/Favorites/Recent | switch mode |
| Station row left area | select + play + focus |
| Station favorite icon | toggle favorite |
| Station list wheel/scrollbar | scroll; hover updates selection |
| Player logo/name | no action |
| Track line | copy `artist - title` (or title) to clipboard |
| Playing favorite | toggle favorite for playing station |
| Previous | `playerAction("previous")` |
| Play/Pause | toggle if running else play selected |
| Next | `playerAction("next")` |
| Stop | `stopPlayer()` |
| Mute | `playerAction("mute")` |
| Volume slider | drag sets volume; right-click mute |
| Speaker button | open/close output menu |
| Output row | select sink |
| Output menu outside | close |
| Help pane | scroll; close via Escape/`?` |

### 4.3 Bar widget

`BarWidget.qml` uses the same status file (`BarWidget.qml:79-87`) and player commands:

| Input | Behavior |
|---|---|
| Left click | `omarchy-shell shell toggle akshar.radio-atlas` (`158-179`) |
| Middle click | `omarchy-shell shell summon akshar.radio-atlas '{"action":"random"}'` |
| Right click | if state not ready → nothing; if resume action running → stop; if stopped → toggle; if running → stop; else resume (`147-157`) |
| Wheel | volume by sign, ±5 per event (`181-183`, `68-77`) |

Bar icon `\uf0ac`; tooltip states: `"Radio stopped"`, `"Open Radio Atlas"`, `"Playing: ..."`, `"Radio paused: ..."`, with ` · muted` or ` · N%`, stream-error prefix (`112-139`).

---

## 5. Helper processes and data contracts

### 5.1 Wrapper `RadioProcess`

`RadioProcess.qml`:

- Properties: `command`, `running`, `timeoutSeconds=60`, `stdout`, `stderr`, `request`, `pending`; signal `exited(exitCode, exitStatus)` (`7-15`).
- On run: command becomes `["python3", <radio-run>, "<timeoutSeconds>", ...command]` (`30-33`).
- Sets `pending`; emits `exited` only once (`17-20`).
- Turning `running` off while worker runs sends signal 15 (`22-27`).
- Failed start is reported as exit 127 after `Qt.callLater` because Quickshell may not emit exit (`34-38`, `48-56`).
- Default deadline for every panel/bar helper is 60 s.

### 5.2 Invocation table

| ID | Command | Args | Success output / contract |
|---|---|---|---|
| `windowSetupProcess` `1033-1052` | `radio-window` | `WIDTH HEIGHT` | No JSON. Exit 0 or 2 continue; 2 = no Lua rules; other exit aborts open |
| `statusInitProcess` `1054-1060` | `radio-player` | `status` | Writes/prints player status JSON; exit 0 enables status file |
| `fetchProcess` `1062-1152` | `radio-fetch` | `world` \| `search QUERY` \| `country CC` \| `random EXCLUSIONS` | JSON array of station objects |
| `worldExpandProcess` `1154-1196` | `radio-fetch` | `world-more` | JSON array of station objects |
| `volumeProcess` `1197-1233` | `radio-player` | `volume N` | Player status JSON |
| `outputsProcess` `1234-1277` | `radio-player` | `outputs` | `{"outputs":[{"id":str,"label":str}]}` |
| `outputProcess` `1278-1301` | `radio-player` | `output [SINK]` | Player status JSON |
| `playerActionProcess` `1302-1329` | `radio-player` | `play UUID SCOPE` or `toggle\|next\|previous\|mute` | Player status JSON |
| `stopProcess` `1330-1362` | `radio-player` | `stop` | Player status JSON + `canceledGeneration`,`stopGeneration` |
| `stateProcess` `1363-1401` | `radio-state` | `get` \| `favorite UUID [selection]` | State JSON |
| `historyProcess` `1402-1429` | `radio-state` | `played UUID [selection]` | State JSON |
| `pasteProcess` `SearchField.qml:131-150` | `radio-clipboard` | optional `--primary` | Plain text on stdout, 0–4096 bytes, exit 0 |

Background/cache calls made by helpers, not QML:

- `radio-fetch` calls itself via `python3 radio-run 90 --independent radio-fetch refresh-world|refresh-country CC`, detached (`radio-fetch:218-225`, `252-259`).
- `radio-player` starts `radio-session`/mpv and optional click-count curl (`radio-player:611-641`, `650-655`).

### 5.3 Station JSON (fetch results)

Normalized from Radio Browser (`radio-fetch:57-96`):

```json
{
  "uuid": "string, max 64, no CR/LF/TAB",
  "name": "string, max 160, default 'Unknown station'",
  "url": "string, max 2048; url_resolved if nonempty else url",
  "homepage": "string, max 2048",
  "favicon": "string, max 2048",
  "country": "string, max 100",
  "countryCode": "string, max 2, uppercase",
  "state": "string, max 100",
  "language": "string, max 120",
  "tags": "string, max 500",
  "codec": "string, max 32",
  "bitrate": number, default 0,
  "votes": number, default 0,
  "clicks": number, default 0,
  "latitude": number|null,
  "longitude": number|null
}
```

Filtering: response array ≤ max records; URL must match `^https?://` case-insensitive; lat/lon ranges; dedupe by UUID; final max 500. `clean()` replaces CR/LF/TAB with spaces and collapses double spaces; `compact()` removes them.

### 5.4 Radio Browser requests

Discovery (`radio-fetch:28-53`):

1. `getent ahostsv4 all.api.radio-browser.info`; unique IPs.
2. Reverse lookup each; keep hostnames matching `^[A-Za-z0-9.-]+\.api\.radio-browser\.info$`.
3. `shuf` mirrors; fallback `https://all.api.radio-browser.info`.

Request wrapper:

- `setpriv --pdeathsig TERM curl --fail --silent --show-error`
- `--connect-timeout 4`; `--max-time 12`, or `45` when max records ≥ 500
- `--retry 3 --retry-all-errors --retry-delay 0 --retry-max-time <max>`
- `--max-filesize 4194304`, `--proto '=https'`
- UA `Radio Atlas/0.2.0 (https://github.com/AksharP5/omarchy-radio-atlas)`
- response must be one JSON array with length ≤ requested max.

| Action | Endpoint and query |
|---|---|
| world | `/json/stations/search` + `has_geo_info=true&hidebroken=true&order=clickcount&reverse=true&limit=500` (`radio-fetch:198-205`) |
| world-more | `/json/stations/search` + `hidebroken=true&order=random&limit=500` (`371-388`) |
| country | `/json/stations/bycountrycodeexact/CC` + `hidebroken=true&order=clickcount&reverse=true&limit=25` (`240-251`) |
| search | 3 parallel `/json/stations/search`: `name=Q`, `country=Q` (or `countrycode=CODE`), `tag=Q`; each `hidebroken=true&order=clickcount&reverse=true&limit=80`; union normalized to max 500 (`313-369`) |
| random | `/json/stations/search` + `hidebroken=true&order=random&limit=60`; filter mappable (lat+lon or 2-letter country); exclude requested + saved recent 30; shuffle (`433-455`) |
| resolve | `/json/stations/byuuid` + `uuids=...` (`390-399`) |

Country alias lookup for search reads `assets/country-search.json` and uses exact trimmed lowercase key (`radio-fetch:314-328`). Search fails entirely if any of the three requests fails; stderr `Station service is unavailable`.

Cache:

- runtime `$XDG_RUNTIME_DIR/omarchy-radio-atlas`; world cache `$XDG_CACHE_HOME|$HOME/.cache/omarchy-radio-atlas/world.json`; country cache `<cache>/countries/CC.json`; TTL 1440 min each (`radio-fetch:12-23`).
- world cache valid if nonempty, ≤4 MiB, array length 1–500.
- country cache valid if nonempty, ≤4 MiB, array ≤25 and every `countryCode` matches.
- country fallback: filter world cache/world runtime up to 100 (`publish_world_country`, `262-285`).
- fresh cache served immediately; stale triggers detached refresh.
- `radio-fetch` action validation: `country` two letters; `search` nonempty ≤128 chars; `random` exclusions valid regex ≤4096 chars; `resolve` IDs valid ≤4096 chars (`416-460`).

### 5.5 Player status JSON

From `radio-player status` (`209-296`):

```json
{
  "running": true,
  "stopped": false,
  "paused": false,
  "muted": false,
  "title": "string, CR/LF/TAB→space, max 512",
  "playlistPosition": -1,
  "playlistCount": 0,
  "volume": 70,
  "output": "sink id without 'pipewire/' or empty for auto",
  "artwork": "file:///... or empty",
  "loaded": false,
  "error": "failure message or empty",
  "errorDetail": "detail or empty",
  "station": {
    "uuid": "max 64",
    "name": "max 160",
    "country": "max 100",
    "countryCode": "max 2",
    "latitude": number|null,
    "longitude": number|null
  }
}
```

- `stopped` = no failure and `idle-active`.
- `paused` = failure exists or pause property true.
- `output` maps `auto` → `""` and strips `^pipewire/`.
- `loaded` only true when previous status had `loaded:true` for the same station UUID; drives one-time history recording.
- No player / failed IPC fallback omits `stopped`, `artwork`, `error`, `errorDetail` (`234-239`):

```json
{"running":false,"paused":false,"muted":false,"title":"","playlistPosition":-1,
 "playlistCount":0,"volume":70,"output":"","loaded":false,"station":{}}
```

`stop` adds:

```json
{"canceledGeneration":"N","stopGeneration":"N+1"}
```

`outputs`:

```json
{"outputs":[{"id":"sink-name","label":"description or id"}]}
```

RAOP labels append `" · "` + last 4 dot-separated components (`radio-player:457-485`).

Player process contract for QML:

- `play UUID SCOPE`: sources `world`/`results` runtime JSON, `selection` runtime play-selection, `favorites`/`recent` state arrays; validates UUID, URL `^https?://`, no CR/LF; rotates queue to selected; writes playlist; starts or reloads mpv.
- `toggle`: script message; failure retries failed position, otherwise cycles pause.
- `next`/`previous`: script message; restores cursor if idle/failed, then playlist next/prev force.
- `mute`: cycles mute.
- `volume N`: integer 0–100; persists.
- `output [SINK]`: validates sink is listed; mpv `audio-device` `auto` or `pipewire/SINK`; persists.
- `stop`: increments generation, quits mpv or kills tracked process, returns status.
- `resume`: recent[0] or exit 3 `"No station has been played yet"`.
- mpv limits: 1 GiB address space, core 0; `--cache-secs=20`, `--demuxer-max-bytes=8MiB`, back 2 MiB, network timeout 30, unsafe playlists/scripts/ytdl off, volume max 100, loop playlist inf, no video, audio client `Radio Atlas` (`radio-player:581-611`).

### 5.6 Saved state JSON

`radio-state` (`radio-state:21-55`, `141-194`):

```json
{
  "favorites": [ station, ... max 500 ],
  "recent": [ station, ... max 30 ],
  "volume": 70,
  "output": "",
  "allowFakeIp": false
}
```

- Initial: `{"favorites":[],"recent":[],"volume":70}`.
- Validation: object; arrays; limits; volume 0–100 default 70; output `^[A-Za-z0-9._:+-]{0,160}$`; `allowFakeIp` optional boolean.
- Invalid existing state → exit 4, refuses overwrite.
- `favorite UUID [selection]`: selection source checked first (`favorite-selection.json`), then playlist/results/world, then state arrays; remove if present, else prepend and truncate 500.
- `played UUID [selection]`: selection source `history-selection.json`, then same fallbacks; prepend, dedupe, truncate 30.
- `get` prints full state.
- volume/output scalar writes preserve schema and enforce file size.
- Runtime arrays are reset to `[]` if invalid/oversized.

Paths: runtime `.../play-selection.json`, `favorite-selection.json`, `history-selection.json`, `playlist.json`, `status.json`, `player.generation`; state `$XDG_DATA_HOME|$HOME/.local/share/radio-atlas/state.json`.

### 5.7 Clipboard helper

`radio-clipboard`:

- `wl-paste --no-newline --type text`, optional `--primary` (`20-27`).
- `setpriv --pdeathsig KILL`; separate session.
- max 4096 bytes, 2 seconds; timeout or overflow → stderr and exit 1 (`MAX_BYTES`, `TIMEOUT_SECONDS`, `37-66`).
- SearchField only accepts output if exit 0, same edit revision, still focused, and selection start/end unchanged (`SearchField.qml:141-150`).

### 5.8 `radio-run` contract

- Args: `SECONDS COMMAND [ARG...]`; if first command arg is `--independent`, remove it and skip parent-death/parent-identity checks (`radio-run:13-23`, `109-133`).
- `0 < seconds <= 300`, else 2 (`17-18`).
- subreaper; parent death signal TERM for non-independent (`26-29`).
- signals TERM/INT/HUP set cancel; parent PID mismatch → 125 (`36-40`).
- child `start_new_session`, stdin `/dev/null`, stdout/stderr pipes (`43-47`).
- stdout cap 4,194,304; stderr cap 65,536; overflow prints `"Radio Atlas command output exceeded its limit"` and 125 (`53-85`).
- poll loop 25 ms; after child exit drain up to 100 ms; child signal exit → `128 − code` (`84-96`).
- timeout prints `"Radio Atlas command timed out"`, returns 124 (`56-62`).
- exec failure prints `radio-run: ...`, 127 (`43-47`).
- cleanup kills process group TERM, waits 250 ms, then KILL; reaps grandchildren (`99-108`).
- launcher forks guardian; forwards parent TERM/INT/HUP; waits guardian status (`109-136`).

---

## 6. Theme, colors, typography

Source bindings (`RadioAtlas.qml:128-143`):

| Token | Source / value |
|---|---|
| `background` | `Commons.Color.menu.background` |
| `foreground` | `Commons.Color.menu.text` |
| `border` | `Commons.Color.menu.border` — declared but never used |
| `accent` | `Commons.Color.accent` |
| `urgent` | `Commons.Color.urgent` |
| `dim` | foreground at 56% alpha |
| `faint` | foreground at 12% alpha |
| `favoriteColor` | light `#8a6100`; dark `#f2c94c` |
| `mapBackground` | light `#e7e6e1`; dark `#090a0c` |
| `mapSphere` | light `#d2d0ca`; dark `#11151a` |
| `mapLand` | light `#a9aaa6`; dark `#283039` |
| `mapGrid` | light `#3f454a`; dark `#7d8791` |
| globe outline | light `#3c4247`; dark `#9099a3` (`1719`) |
| globe signal | light `#202428`; dark `#d9dee3` (`1720`) |
| globe accent | theme accent |
| globe text | foreground |
| globe font | `Style.font.menuFamily` |

`lightTheme` is luminance > 0.5 (`RadioAtlas.qml:127-128`). Theme switches update globe immediately (`Globe.qml:595-602` repaint bindings).

Other colors:

- card border `Border.flat(faint, 1)`, radius `Style.cornerRadius` (`1504-1509`).
- player panel tint foreground 4% alpha; top divider foreground 20% alpha (`2121-2133`).
- station selected fill `Style.selectedFillFor(foreground,accent)`; hover `Style.hoverFillFor`.
- SearchField background `Style.controlFill(activeFocus, hovered, foreground, accent)`; border spec `Border.controlSpec("focus"|"hover-cursor"|"normal", foreground, accent)`; selection `Style.selectionFillFor`; placeholder `Qt.darker(foreground,1.6)` (`SearchField.qml:12-18`, `96-110`).

Typography:

| Element | Font |
|---|---|
| Window title, help heading | `Style.font.menuFamily`, `heading`, bold |
| Tabs, captions, map hint/count, status | `caption` |
| Station name, player name, empty text, help actions | `body` |
| Track line | `bodySmall` |
| Search field | `Style.font.family`, `body` |
| Help section titles/inputs | `caption`, bold |
| Icons | Button icon font from shell |

No numeric font sizes are in the repo. Tests vary `Style.fontBaseSize` 12/17/24 and verify header fits at 1180/1068/580/480 px (`tests/header-layout.test.mjs`).

Icons:

- `\uf074` random/shuffle
- `\uf067` zoom in
- `\uf068` zoom out
- `\uf005` solid star / `\uf006` hollow star
- `\uf048` previous
- `\uf04b` play
- `\uf04c` pause
- `\uf051` next
- `\uf04d` stop
- `\uf026` muted / `\uf028` volume
- `\uf0a1` speaker/output
- `\uf00d` close
- `\uf0ac` bar globe

Font Awesome / Nerd Font dependency is external.

---

## 7. User-visible text, verbatim

### Window / header / map

- `"RADIO ATLAS"` (`RadioAtlas.qml:1609`)
- `"Search station, country, or genre"` (`1624`)
- `"Tune randomly (R)"` (`1644`)
- `"?"` (`1656`)
- `"Hide controls (?)"` / `"Show controls (?)"` (`1659`)
- `"Close"` (`1675`)
- `"Zoom in"`, `"Zoom out"` (`1764`, `1801`)
- `"World"`, `"Favorites"`, `"Recent"` (`1896`, `1906`, `1916`)
- `"LOADING STATIONS"` (`2111`)
- `"Drag or flick to spin · wheel to zoom · click a signal or country"` (`1834-1836`)
- `"<activeCountryName> · click another country to browse"` (`1834-1836`)
- `"<N> signals"` (`1857`)
- Globe accessibility: `"Interactive world radio globe"`; `"Drag or flick to rotate, use the mouse wheel to zoom, and select a station signal or country"` (`Globe.qml:60-61`)
- Globe tooltips: `"Landed near · "`, `" · approximate location"`, `"approximate location"` (`Globe.qml:889-904`)

### Empty states (`RadioAtlas.qml:905-914`)

- `"No favorites yet. Select a station and press F."`
- `"No listening history yet."`
- `"No stations match “<query>”."`
- `"No working stations found in <country>."` (fallback `"this country"`)
- `"No working stations found."`

### Errors / warnings

- `"Map data could not be loaded"` (`926`)
- `"Showing cached stations · Radio Browser is unavailable"` (`1125`)
- `"Radio Browser is unavailable. Try again shortly."` (`1126`)
- `"Station data was not valid"` (`1130`)
- `"Could not prepare this station"` (`599`)
- `"Player status is unavailable"` (`700`)
- `"Saved stations could not be loaded"` (`814`)
- `"Favorite could not be updated"` (`848`)
- `"Listening history could not be updated"` (`1420`)
- `"Could not change volume"` (`1219`)
- `"Audio outputs are unavailable"` (`1249`, `1261`)
- `"Could not change audio output"` (`1298`)
- `"Could not play this station"` / `"Player action failed"` (`1322-1323`)
- `"Could not stop the player"` (`1340`)
- `"No other audio outputs found"` (`2526`)
- Console-only warnings: `"Country names could not be loaded:"`, `"Country cache could not be loaded:"`, `"Playback station could not be captured:"`, `"Radio Atlas window setup failed with exit code"` (`25`, `515`, `874`, `1040`)
- Helper stderr includes `"Radio Atlas command timed out"`, `"Radio Atlas command output exceeded its limit"`, `"Radio player is unavailable"`, `"Radio player could not start"`, `"Station is unavailable or has an unsafe stream URL"`, `"Station data is unavailable or invalid"`, `"Radio playback was canceled"`, `"No station has been played yet"` (`radio-run`, `radio-player`).

### Player panel

- `"Nothing playing"` (`2177`)
- `"Unknown station"` (`2176`)
- `"Choose a signal to begin"` (`2232`)
- `"Stopped"` / `"Paused"` / `"Live"` (`2233`)
- `" · <N> stations queued"` (`2234`)
- `"<streamError>. Play to retry, or Next."` (`2230`)
- Track copy: `"Copy: <text>"` / `"Copied: <text>"` (`2213-2214`)
- Favorite: `"Remove favorite"` / `"Add favorite"` (`2064`)
- Playing favorite: `"Remove playing station from favorites"` / `"Add playing station to favorites"` (`2250-2252`)
- `"Previous station"` (`2285`)
- `"Retry station"` / `"Pause"` / `"Play"` (`2296-2297`)
- `"Next station"` (`2308`)
- `"Stop"` (`2319`)
- `"Unmute"` / `"Mute (M)"` (`2362`)
- `"Choose audio output"` / `"Audio output: <label>"` (`2411-2413`)

### Output menu

- `"AUDIO OUTPUT"` (`2473`)
- `"System default"` (`72`)
- `"No other audio outputs found"` (`2526`)

### Help page

- `"CONTROLS"` (`2574`)
- Section `"KEYBOARD"` (`185`):

| Input | Action |
|---|---|
| `/` | Search |
| `UP / DOWN` | Select station |
| `ENTER` | Play selected station |
| `SPACE` | Play or pause |
| `R` | Tune randomly |
| `F` | Favorite selected station |
| `M` | Mute or unmute |
| `+ / -` | Change volume |
| `ESC` | Back, clear, or close |
| `?` | Show or hide controls |

- Section `"MOUSE AND BAR"` (`201`):

| Input | Action |
|---|---|
| `DRAG / FLICK` | Spin globe |
| `GLOBE WHEEL` | Zoom |
| `CLICK SIGNAL` | Play station |
| `CLICK COUNTRY` | Browse stations |
| `BAR LEFT` | Open or close |
| `BAR MIDDLE` | Tune randomly |
| `BAR RIGHT` | Stop or resume playback |
| `BAR WHEEL` | Change volume |
| `SPEAKER` | Choose audio output |

### Manifest / bar copy

- Name `"Radio Atlas"`; description `"Explore live radio on a rotatable globe and play stations through Omarchy's media controls."`
- Bar display name `"Radio Atlas"`; description `"Open the world radio globe"`; category `"Media"`.
- Bar tooltips: `"Radio stopped"`, `"Open Radio Atlas"`, `"Playing: ..."`, `"Radio paused: ..."`, ` · muted`, ` · N%` (`BarWidget.qml:112-139`).

---

## 8. Linux-specific → Windows equivalent

| Linux/Omarchy mechanism | Windows equivalent |
|---|---|
| Hyprland `FloatingWindow`, `HyprlandWindow.opacity`, `refreshMonitors` (`RadioAtlas.qml:1486-1520`) | Win32 `WS_POPUP` layered window; `SetWindowPos`; `UpdateLayeredWindow`; `SetLayeredWindowAttributes` |
| Hyprland `hyprctl eval` Lua window rule, class/title match (`radio-window`) | No WM rule needed; `CreateWindowEx` with chosen class/title; size from `MonitorFromWindow`/`GetMonitorInfo` |
| `monitor.lastIpcObject.reserved` (`RadioAtlas.qml:157-160`) | `MONITORINFO.rcWork` (already excludes taskbar); account for auto-hide taskbar |
| Hyprland `openwindow` screensaver class (`290-301`) | `WTSRegisterSessionNotification` / `WM_WTSSESSION_CHANGE`; `SPI_GETSCREENSAVERRUNNING` |
| `configreloaded` event (`289-292`) | `WM_SETTINGCHANGE`, `WM_DISPLAYCHANGE`, `WM_DPICHANGED` |
| `qs.Commons` `Color` / `Style` / `Border` | Registry `AppsUseLightTheme`; `UISettings.GetColorValue(UIColorType.Accent)`; `GetSysColor`; `SystemParametersInfo(SPI_GETNONCLIENTMETRICS)`; own spacing scale |
| `FileView` watch + atomic writes (`925-1010`) | `ReadDirectoryChangesW` + overlapped I/O, or timer polling; `MoveFileEx(MOVEFILE_REPLACE_EXISTING)` |
| `Quickshell.env("XDG_RUNTIME_DIR")` etc. | `%LOCALAPPDATA%\RadioAtlas\` for state/cache; `%TEMP%` for runtime; `SHGetKnownFolderPath` |
| `RadioProcess` + `radio-run` (`RadioProcess.qml:30-33`) | `CreateProcessW` with `CREATE_NO_WINDOW`; Job Object `KILL_ON_JOB_CLOSE` + process memory limit; `WaitForSingleObject` timeout |
| `python3 radio-run` wrapper (`radio-run`) | Native Rust supervisor; no Python |
| `curl` with retries/max size (`radio-fetch:98-160`) | `WinHTTP`/`reqwest` with connect/read timeouts, body cap, TLS, proxy support |
| `getent ahostsv4` + reverse DNS (`radio-fetch:28-53`) | `DnsQuery_A` for A records; `getnameinfo` reverse lookup; shuffle |
| `jq` normalization (`radio-fetch:57-96`) | `serde_json` structs + explicit field limits |
| `shuf` (`radio-fetch:451-455`) | Fisher–Yates shuffle |
| `flock` locks (`radio-fetch:404-414`, `radio-state:16`, `radio-player:30-31`) | Named mutex or `LockFileEx` |
| `setpriv --pdeathsig`, `prlimit`, `setsid`, `MALLOC_ARENA_MAX` (`radio-player:580-611`) | Job Object limits, `CREATE_NEW_PROCESS_GROUP`, explicit teardown; no `pdeathsig` equivalent |
| `mpv` process + Unix socket IPC + `radio-status.lua` (`radio-player:535-641`) | `libmpv` DLL with `mpv_observe_property`, or Media Foundation; direct API removes socket/Lua |
| `radio-status.lua` status file / property observers (`radio-status.lua`) | libmpv property observation callbacks; write own status struct |
| `pactl -f json list sinks` + PipeWire (`radio-player:457-485`) | `IMMDeviceEnumerator::EnumAudioEndpoints(eRender)` + `IPropertyStore` friendly names; WASAPI endpoint IDs |
| `audio-device=pipewire/<sink>` (`radio-player:525-533`) | libmpv `wasapi/<device-id>` or WASAPI `IAudioClient` endpoint selection |
| MPRIS bridge (`radio-mpris`; README) | Windows SMTC (`SystemMediaTransportControls`); for unpackaged exe use WinRT interop or a sparse package |
| `wl-paste` / primary selection (`radio-clipboard`) | `OpenClipboard` + `GetClipboardData(CF_UNICODETEXT)`; no primary selection; own 4 KiB/2 s guard |
| Track copy `Quickshell.clipboardText` (`RadioAtlas.qml:1020-1025`) | `SetClipboardData(CF_UNICODETEXT)` |
| Wayland drag/drop rejection (`SearchField.qml:126-129`) | Do not enable `WS_EX_ACCEPTFILES`; ignore `WM_DROPFILES` |
| QML text editing/IME (`SearchField.qml`) | Custom single-line editor with `WM_CHAR`, `WM_KEYDOWN`, IMM32; or subclass EDIT and enforce 128 chars |
| Qt `FileView`/`Process`/`Canvas` | GDI+/Direct2D, `ReadDirectoryChangesW`, Win32 process API |
| Font Awesome glyphs | Segoe Fluent Icons / Segoe MDL2 Assets equivalents, or bundle icon font |
| `org.quickshell` / `Radio Atlas` window class/title | Win32 class/title; no match rule |
| `omarchy-shell shell toggle/summon` (`BarWidget.qml:158-179`) | Named pipe/mailslot IPC from taskbar widget to main app; command struct with `action:"random"` |
| Wayland network namespace / proxy (`radio-proxy`; README) | No netns; direct sockets; optional Windows Firewall/AppContainer not equivalent |

---

## 9. Constants and timers

| Constant | Value | Source |
|---|---|---|
| World catalog cap | 5000 | `RadioAtlas.qml:55` |
| Geo merge cap | 5500 | `RadioModel.js:461-481` |
| Selection snapshot | max 500 rows / 4,194,304 bytes | `RadioModel.js:6`, `578-593` |
| Search local preview | 150 | `RadioAtlas.qml:452` |
| Search remote | 3 × 80, max 500 | `radio-fetch:330-369` |
| Country list merge | max 500 | `RadioAtlas.qml:494` |
| Country cache | max 25 / 4 MiB | `RadioAtlas.qml:500-517` |
| Playlist JSON | max 500 / 4 MiB | `RadioAtlas.qml:863-871` |
| Player status | max 65,536 chars | `RadioAtlas.qml:651` |
| Output ID | `^[A-Za-z0-9._:+-]{1,160}$` | `RadioAtlas.qml:1264` |
| Search length | 128 | `SearchField.qml:14` |
| Search debounce | 300 ms | `RadioAtlas.qml:1431-1436` |
| World expansion default | 1600 ms | `1439-1449` |
| Expansion after open | 800 ms | `256` |
| Expansion after world fetch | 1200 ms | `1090` |
| Expansion no-add retry | 10,000 ms | `1182` |
| Expansion failure retry | 30,000 ms | `1166`, `1178` |
| Expansion miss limit | 3 | `364` |
| Window setup retry | 100 ms | `1451-1456` |
| Window reveal | 50 ms | `1458-1465` |
| Volume debounce | 90 ms | `1467-1472` |
| Copy feedback | 1200 ms | `1027-1031` |
| Process default deadline | 60 s | `RadioProcess.qml:10` |
| Background refresh deadline | 90 s | `radio-fetch:219`, `253` |
| Clipboard | 4096 bytes / 2 s | `radio-clipboard:13-14` |
| Curl connect / max | 4 s / 12 s or 45 s | `radio-fetch:105-111` |
| World/country cache TTL | 1440 min | `radio-fetch:20-21` |
| mpv address-space cap | 1 GiB | `radio-player:21`, `581` |
| mpv IPC cap | 65,536 bytes | `radio-player:20` |
| mpv demuxer caps | 8 MiB / 2 MiB | `radio-player:595-596` |
| mpv network timeout | 30 s | `597` |
| Globe zoom | 0.72–24, 1.5×, 180 ms | `Globe.qml:17-18`, `176-201` |
| Globe wheel | `exp(deltaY/720)` | `Globe.qml:814-820` |
| Globe kinetic | 120/2400/1800, max frame 0.1 s, sample 100 ms | `Globe.qml:23-27` |
| Globe hit radius | 12 px | `Globe.qml:11` |
| Globe projection radius | `0.44 * min(w,h) * scale` | `RadioModel.js:386-396` |
| Globe lat clamp | ±78 | `Globe.qml:184-192` |
| Station row | 64 scaled px | `RadioAtlas.qml:1988` |
| Logo | 38 scaled px | `2144-2148` |
| Zoom controls | 34×69 scaled px | `1740-1741` |
| Output menu list max height | 320 scaled px | `2488` |

---

## 10. Porting risks / gaps

- **Biggest risk: globe.** QML `Canvas` draws the orthographic sphere, land polygons, grid, signals, hover/landing highlights, kinetic drag/flick, and wheel zoom. Windows equivalent requires a full GDI+/Direct2D renderer and the `RadioModel.js` projection/clipping math; this is far more work than the list/player UI.
- **mpv replacement.** `libmpv` preserves station URLs, playlists, ICY metadata, volume, and device selection with least behavioral drift; Media Foundation/WASAPI is lighter but needs playlist/metadata/HTTP edge-case work. The 1 GiB/prlimit/job-object limits and process cleanup semantics must be recreated.
- **Exact spacing/font values unavailable.** `Style.space`, `Style.spacing.*`, `Style.font.*`, `Color.*`, `Border.*` live in the Omarchy shell, not this repo. Use the structural formulas above and tune after visual comparison; tests only pin behavior at `fontBaseSize` 12/17/24.
- **Hyprland sizing.** `reserved` and logical screen dimensions are Hyprland-specific. On Windows, `rcWork` and per-monitor DPI replace them; verify mixed-DPI and taskbar auto-hide.
- **Window reveal.** The 50 ms timer + opacity 0/1 exists because Quickshell maps the window after setting the rule. Win32 can create hidden, size/position, then `ShowWindow(SW_SHOWNOACTIVATE)`; no reveal delay needed.
- **File watching.** `FileView` `watchChanges` + `atomicWrites` assumes rename-based writes. Use `ReadDirectoryChangesW` with rename/size filtering and tolerate partial writes.
- **No write access.** This report could not be saved to `local://atlas-ui.md` by this read-only worker; main agent must persist it.
- Not audited in depth: `radio-mpris`, `radio-session`, `radio-proxy`, `radio-sandbox`, `radio-favicon`, full `Globe.qml` paint pipeline, and test fixtures. Their public contracts used above are from README and call sites.