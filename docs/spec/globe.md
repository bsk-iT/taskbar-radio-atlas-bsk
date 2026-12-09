# omarchy-radio-atlas v0.2.x — Globe + RadioModel reverse-engineering spec

Repo root: `E:\Projetos\taskbar-radio-atlas-bsk\fork\omarchy-radio-atlas`. All paths relative. No files modified.

## 0. Port summary

- Globe is orthographic (“turntable”): `centreLatitude`, `centreLongitude`, `globeScale`; no roll, no pan, no perspective (`Globe.qml:14-18`; `RadioModel.js:136-168`).
- Sphere radius is `min(w,h) * 0.44 * scale`; zoom changes radius only, centered on viewport (`Globe.qml:64-66`).
- Countries are precomputed unit-sphere vectors, projected each paint, clipped at the horizon with interpolated intersections and an arc-filled cap (`Globe.qml:216-238,316-438`).
- Stations are precomputed unit-sphere vectors; per paint: rotate, depth-cull, screen-cull, draw circle; hit test over last paint’s screen positions (`Globe.qml:256-278,440-499,544-559`).
- Drag is incremental delta → longitude/latitude; release launches linear-deceleration inertia in screen px/s (`Globe.qml:111-116,757-806`; `RadioModel.js:70-134`).
- All map/search data is bundled; no runtime dependency for globe (`RadioAtlas.qml:917-936`).
- Tests and benchmark are Qt/QML/Linux-only. GDI port can keep the math; replace every Qt drawing primitive.

## 1. Globe.qml

### 1.1 Scene and state constants

| Item | Value | Source |
|---|---:|---|
| Root | `Item` | `Globe.qml:4-5` |
| Imports | `QtQuick`, `RadioModel.js` | `Globe.qml:1-2` |
| Country data | `countries` array of GeoJSON features | `Globe.qml:7` |
| Stations | `stations` array of station objects | `Globe.qml:8` |
| Selected | `selectedStation`; string uuid derived | `Globe.qml:9-10` |
| Marker hit radius | `12` logical px | `Globe.qml:11` |
| Active country | uppercase 2-letter code string | `Globe.qml:12` |
| Start camera | lat `18`, lon `-20` | `Globe.qml:14-15` |
| Start zoom | `1` | `Globe.qml:16` |
| Min/max zoom | `0.72` / `24` | `Globe.qml:17-18` |
| Zoom button availability | compare target ±`0.001` | `Globe.qml:19-20` |
| Drag sensitivity | lon `0.22`, lat `0.18` per px, divided by scale | `Globe.qml:21-22,111-116` |
| Kinetic launch floor | `120` px/s | `Globe.qml:23` |
| Kinetic speed cap | `2400` px/s | `Globe.qml:24` |
| Kinetic deceleration | `1800` px/s² | `Globe.qml:25` |
| Max accepted frame time | `0.1` s | `Globe.qml:26` |
| Max sample age | `100` ms | `Globe.qml:27` |
| Latitude clamp | `-78..78` | `Globe.qml:111-116,184-193,827-857` |
| Background | `#090a0c` | `Globe.qml:29` |
| Sphere | `#11151a` | `Globe.qml:30` |
| Land | `#283039` | `Globe.qml:31` |
| Grid | `#7d8791` | `Globe.qml:32` |
| Outline | `#9099a3` | `Globe.qml:33` |
| Signal/marker | `#d9dee3` | `Globe.qml:34` |
| Accent | `#ff8a3d` | `Globe.qml:35` |
| Tooltip text | `#f3f4f5` | `Globe.qml:36` |
| Font | `monospace` default; host overrides with `Style.font.menuFamily` | `Globe.qml:37`; `RadioAtlas.qml:1723` |
| Canvas strategy | `Canvas.Cooperative` | `Globe.qml:637` |
| Accessibility | role `Pane`, name/description strings | `Globe.qml:60-62` |

Runtime theme overrides in host (`RadioAtlas.qml:139-142,1716-1723`):
`mapBackground` light `#e7e6e1` / dark `#090a0c`;
`mapSphere` light `#d2d0ca` / dark `#11151a`;
`mapLand` light `#a9aaa6` / dark `#283039`;
`mapGrid` light `#3f454a` / dark `#7d8791`;
outline light `#3c4247` / dark `#9099a3`;
signal light `#202428` / dark `#d9dee3`;
accent = theme accent; text = menu foreground.

### 1.2 Projection

Orthographic, unit sphere. Precompute world vector from lat/lon:

```
φ = lat·π/180
λ = lon·π/180
wx = cosφ·cosλ
wy = cosφ·sinλ
wz = sinφ
```

Per paint, with camera `φ0`, `λ0`:

```
horizontal = wx·cosλ0 + wy·sinλ0
px         = wy·cosλ0 − wx·sinλ0
py         = cosφ0·wz − sinφ0·horizontal
depth      = sinφ0·wz + cosφ0·horizontal
screenX    = cx + px·R
screenY    = cy − py·R
```

Equivalent `RadioModel.project` returns `x=px`, `y=py`, `z=depth` (`RadioModel.js:136-150`). `depth >= 0` is the visible hemisphere.

Inverse (`RadioModel.js:152-168`):

```
nx = (x−cx)/R
ny = −(y−cy)/R
rho2 = nx²+ny²
if rho2 > 1: miss
z = sqrt(1−rho2)
lat = asin(ny·cosφ0 + z·sinφ0)
lon = wrap(λ0 + atan2(nx, z·cosφ0 − ny·sinφ0))
```

`wrapLongitude` maps to `[-180,180)` (`RadioModel.js:12-16`).

Note: `activateAt` uses item `width/height`; painting and station hit testing use canvas `width/height`. Both are the same size because the Canvas is `anchors.fill` (`Globe.qml:561-573,634-636`).

### 1.3 Paint order

`paintGlobe` (`Globe.qml:501-542`):

1. `ctx.reset()`, fill full canvas with `backgroundColor`.
2. Sphere radial gradient + filled circle radius `R` (`Globe.qml:511-527`).
3. `ctx.save()`, clip to circle radius `R − 0.5`.
4. Grid.
5. Countries.
6. Station markers.
7. `ctx.restore()`.
8. Sphere outline stroke radius `R` (`Globe.qml:538-541`).

Sphere gradient (`Globe.qml:514-527`):
- cached by string `cx,cy,R,sphereColor`.
- radial gradient: inner center `(cx − 0.28R, cy − 0.32R)`, inner radius `0.04R`; outer center `(cx,cy)`, outer radius `R`.
- stops: `0` = `Qt.lighter(sphereColor, 1.7)`; `0.62` = `sphereColor`; `1` = `Qt.darker(sphereColor, 1.8)`.
- `Qt.lighter/darker` are HSV value multiply/divide; Windows must reproduce manually.
- outline: `outlineColor` alpha `0.52`, width `1.1`.

Coordinate system: screen y grows down; projection negates `py`.

### 1.4 Grid

`prepareGridGeometry` (`Globe.qml:240-254`):
- parallels: lat `−60,−30,0,30,60`; lon `−180..180` step `3` → 121 points each.
- meridians: lon `−150..180` step `30` → 12 lines; lat `−90..90` step `3` → 61 points each.
- stored as unit vectors.

`paintGrid` / `paintCurve` (`Globe.qml:280-314`):
- style: `gridColor` alpha `0.18`; line width `clamp(R/500, 0.7, 1.5)`.
- project each point; break the path when `depth < 0`; no horizon interpolation. Lines can stop up to 3° short of the limb.
- one `beginPath`/`stroke` per polyline.

### 1.5 Countries

Preparation (`Globe.qml:216-238`):
- accepts `Polygon` or `MultiPolygon`; otherwise skips.
- uses **only** `polygons[p][0]` — the outer ring. Holes are ignored for drawing.
- ring must have ≥3 points (`prepared.length >= 9`).
- stores `{code: uppercase, rings:[{world: Float64 triplets, projected: preallocated array}]}`.
- no simplification, no per-country bbox, no culling by hemisphere.

Per-paint projection (`Globe.qml:316-438`):
- camera trig computed once per paint.
- fills preallocated `projected` arrays; finds first point with `depth < 0` (`hiddenIndex`).
- fully visible ring: closed path through all points, `fill()` + `stroke()`.
- partially hidden ring: starts at `hiddenIndex`, walks cyclically:
  - hidden→visible: interpolate intersection `t = prevDepth/(prevDepth−currDepth)`; use normalized intersection point on the limb; `moveTo(limb)`; `lineTo(current)`; record `startAngle = atan2(−edgeY, edgeX)`.
  - visible→visible: `lineTo(current)`.
  - visible→hidden: interpolate leaving point; `lineTo(limb)`; `stroke()` the coast segment; then `arc(cx,cy,R,endAngle,startAngle, anticlockwise = ((startAngle−endAngle+2π) mod 2π) > π)`; `closePath()`; `fill()` the limb cap.
- style writes batched: ordinary fill `landColor` alpha `0.9`, stroke `outlineColor` alpha `0.34`, width `0.7`.
- active country (`activeCountryCode`, case-insensitive): fill `accentColor` alpha `0.38`, stroke `accentColor` alpha `0.95`, width `1.5`; restored after all rings.
- default Canvas fill rule applies (nonzero winding).
- holes ignored means South Africa fills over Lesotho in rendering.
- feature order is file order; later features paint over earlier ones.

No anti-meridian special case in drawing: unit vectors handle wrapping. No depth sorting between countries.

### 1.6 Stations / markers

Preparation (`Globe.qml:256-278`):
- skip if `latitude === null` or `longitude === null`; skip non-finite after conversion.
- store `{station, worldX, worldY, worldZ, visible:false, screenX, screenY, depth:-1}`.

Paint (`Globe.qml:440-499`):
- per station: rotate world vector with camera trig.
- `row.visible = depth >= 0`; hidden hemisphere is culled.
- compute screen coords.
- viewport cull: keep if `screenX ∈ [−12, canvasWidth+12]` and `screenY ∈ [−12, canvasHeight+12]`; otherwise `visible=false`.
- selected wins over highlighted; highlighted only if not selected.
- marker radius:
  - selected `4.2`
  - highlighted `3.7`
  - ordinary `1.7 + depth·1.25` (≈`1.7..2.95`)
- ordinary opacity `0.42 + depth·0.48` (≈`0.42..0.90`).
- ordinary fill `signalColor`; selected/highlighted fill `accentColor`, alpha `1`.
- selected ring radius `8.5`, stroke `accentColor` alpha `0.72`, width `1.2`.
- highlighted ring radius `7.5`, stroke alpha `0.92`, width `1.4`.
- after ring, fill style restored to marker color.
- `globalAlpha` restored to `1` at end.
- style conversions: 3 `withAlpha` calls, 5 fill-style writes with 2 active of 5000; verified by `tests/qml/tst_globe.qml:237-263`.

Hit testing (`Globe.qml:544-559`):
- scan `preparedStations` in array order.
- ignore `row.visible === false`.
- squared distance to pointer; initial threshold `12²=144`.
- keep nearest; ties go to the later row.
- uses screen positions from the **last paint**; before first paint, no marker hits.

Click activation (`Globe.qml:561-579`):
1. clear landing highlight.
2. station hit → emit `stationActivated(station)`.
3. else unproject with `(x−w/2)/R`, `−(y−h/2)/R`; if outside sphere, stop.
4. `countryAt(countries, lat, lon)`; first feature whose outer ring contains the point and no hole contains it (`RadioModel.js:196-210`).
5. ignore null, empty code, `"-99"`; emit `countryActivated(uppercased code, name or code)`.

Country hit test is O(features × vertices), no spatial index. Dataset has 10,654 points.

### 1.7 Drag, flick, inertia

Drag handler (`Globe.qml:702-806`):
- left button, `target: null`.
- on active: stop kinetic/zoom, clear flags, emit `interactionStarted`, clear hover, reset motion sample.
- on each translation: record a motion sample, then `rotateByPointerDelta(delta.x, delta.y)`:
  - `lon = wrap(lon − dx·0.22/scale)`
  - `lat = clamp(lat + dy·0.18/scale, −78, 78)`
- motion sample:
  - elapsed since previous sample; ignore if ≤0 or >`250 ms`.
  - velocity = delta·1000/elapsed ms.
  - EMA: first sample direct; then `0.25·old + 0.75·new`.
- release:
  - native velocity from `centroid.velocity`; sampled recent velocity.
  - use sample only if age ∈ `[0,100] ms`, sampled speed > native speed, and directions aligned (`dot > 0`, or native speed 0).
  - otherwise use native.
  - `Qt.callLater`: launch only if not canceled and generation unchanged.
- cancel: no launch; stop kinetic without clearing landing.

Launch (`Globe.qml:86-98`; `RadioModel.js:33-41`):
- clamp vector to max `2400` px/s.
- if speed < `120`, return false (no flick).
- increment `kineticLaunchGeneration`, clear landing highlight and hover, set velocities, start FrameAnimation.

Per frame (`Globe.qml:827-857`; `RadioModel.js:70-134`):
- if `frameTime > 0.1 s`: cancel immediately, clear landing; no landing highlight.
- if `frameTime <= 0`: skip.
- speed = hypot(vx,vy).
- `t = min(dt, speed/1800)`; `next = max(0, speed − 1800·t)`.
- distance = trapezoid `(speed+next)·t/2`.
- direction = velocity/speed; `dx,dy = direction·distance`.
- `lon = wrap(lon − dx·0.22/scale)`; `lat = clamp(lat + dy·0.18/scale, −78, 78)`.
- velocity becomes `direction·next`.
- if at lat clamp and velocity pushes outward, `vy = 0`.
- active if remaining speed `> 1e-9`.
- when inactive: `finishKineticRotation` (`Globe.qml:100-109`):
  - zero velocities, clear hover.
  - landing station = `nearestVisibleStation(stations, lat, lon, selectedUuid, width, height, scale)`.
  - `nearestVisibleStation` chooses maximum `depth` (closest to viewport center), visible hemisphere, inside viewport when dimensions valid; excludes selected uuid if another exists; falls back to selected if it is the only visible station (`RadioModel.js:398-441`).
- physics is constant deceleration, not exponential. At 2400 px/s stop takes 1.333 s and travels 1600 px before sensitivity scaling.

Tap suppression (`Globe.qml:674-700`):
- on press: stop kinetic/zoom; if kinetic was running, set `suppressNextTap`.
- next tap is ignored; then flag resets.
- drag activation resets flag.
- therefore catching a spinning globe does not activate a station.

### 1.8 Zoom

`zoomBy` (`Globe.qml:161-174`):
- stops kinetic (clears landing), stops zoom animation, clears hover.
- target = current animation target if running else current scale.
- target = clamp(target·factor, 0.72, 24).
- if `abs(target−scale) < 0.001`, no animation.
- `NumberAnimation` on `globeScale`, duration `180 ms`, easing `OutCubic` (`Globe.qml:149-155`).
- `zoomIn()` default factor `1.5`; `zoomOut()` inverse.
- wheel: direct set, no animation; factor `exp(angleDelta.y/720)` (120-unit notch ≈ `1.181×`); stops kinetic/zoom, clears hover, `blocking: true` (`Globe.qml:808-825`).
- zoom is center-anchored; no cursor-anchored zoom.

### 1.9 Hover, landing highlight, tooltip

Hover (`Globe.qml:655-672`):
- cursor: closed hand while drag/press; pointing hand over station; open hand otherwise.
- on point move: set `hoverX/Y`, emit `pointerMoved`, set hovered station unless kinetic/drag.
- after every canvas paint: if hovered and not pressed/dragging/kinetic, recompute hovered station from current marker positions (`Globe.qml:638-645`).
- pointer exit clears hover.

Landing highlight:
- set only after kinetic stops (`Globe.qml:100-109`).
- cleared by: start/stop kinetic with `true`, zoom, wheel, drag/press, selection uuid change, hidden, projection loss (`Globe.qml:72-84,591-594,627-633`).
- on station data change, re-find by uuid; if missing, clear; if found, reproject; if hidden, clear (`Globe.qml:126-147`).
- selection metadata update with same uuid does **not** clear it; uuid change does (`Globe.qml:591-594`; `tests/qml/tst_globe.qml:107-119`).

Tooltip (`Globe.qml:859-912`):
- visible if station and not pressed/dragging/kinetic.
- anchor is hovered position, else highlight position; offset `+14,+14`.
- clamped to `8` px margins; max width `280`; landing width `min(280, w−16)`; hover width `min(280,w−16, text implicit +20)`.
- height content + `14`; background = background color alpha `0.94`; border = outline alpha `0.5`, width `1`; radius `2`.
- content width `parent−20`; spacing `2`.
- title `12 px`; landing prefix `"Landed near · "`; hover estimated suffix `" · approximate location"`.
- landing estimated second line `"approximate location"`, `11 px`, alpha `0.66`.
- plain text, right-elided.
- fallback landing station can be the selected station; tooltip can say “Landed near” for it.

### 1.10 Repaint / lifecycle

Change handlers (`Globe.qml:581-633`):
- `countries`: re-prepare; repaint; if `activeCountryCode` set, `focusCountry` (camera jumps to country centroid).
- `stations`: re-prepare; refresh landing highlight; repaint.
- `selectedStationUuid`: clear landing; repaint.
- `activeCountryCode`: repaint.
- colors: repaint each.
- camera lat/lon/scale, width, height, highlighted: update highlight position; repaint.
- `visible=false`: stop kinetic (clear landing) and zoom.
- `Component.onCompleted`: prepare grid, countries, stations; repaint (`Globe.qml:648-653`).

Signals: `stationActivated(station)`, `countryActivated(code,name)`, `interactionStarted()`, `pointerMoved()` (`Globe.qml:55-58`).
Host behavior: `interactionStarted` hides keyboard selection and focuses key catcher; `pointerMoved` hides keyboard selection; station activation selects/plays; country activation browses country (`RadioAtlas.qml:1725-1731`; `RadioAtlas.qml:548-556`).

### 1.11 Linux/Qt → Windows equivalents

| Linux/Qt piece | Windows equivalent |
|---|---|
| Quickshell/QML item + `Canvas` | Win32 HWND + GDI+ `Graphics` on a 32-bit DIB, or Direct2D |
| `Canvas.Cooperative` | no equivalent; draw synchronously in `WM_PAINT` or timer |
| `FrameAnimation` | `SetTimer`/`CreateTimerQueueTimer` at ~60 Hz; `DwmFlush` for vsync |
| `NumberAnimation` 180 ms OutCubic | own timer + `1−(1−t)³` easing |
| `HoverHandler`/`TapHandler`/`DragHandler`/`WheelHandler` | `WM_MOUSEMOVE`, `WM_LBUTTONDOWN/UP`, `WM_MOUSEWHEEL`, `WM_POINTER*` |
| `Qt.rgba`, `Qt.lighter/darker` | ARGB + HSV value multiply/divide; COLORREF is BGR |
| `FileView`, `Qt.resolvedUrl("file://…")` | `CreateFileW`; embed JSON as resource |
| `Accessible.*` | UI Automation |
| `XDG_RUNTIME_DIR`, `XDG_CACHE_HOME` | `%TEMP%`, `%LOCALAPPDATA%` |
| Hyprland `openwindow` / Omarchy summon | `SetWindowPos`, `WS_EX_TOOLWINDOW`, no activation |
| Qt logical px | multiply by `GetDpiForWindow()/96` |
| `Math.imul`, JS f64 | wrapping `u32`; use f64 for projection math |
| `jq`, `shuf`, `python3`, `getent`, `flock`, `setsid` | Rust std/`rand`/HTTP; Windows named mutex |
| mpv | Media Foundation/WASAPI, or embedded libmpv |
| MPRIS | System Media Transport Controls (SMTC) |
| `pactl`/PipeWire sinks | WASAPI `IMMDeviceEnumerator` |
| `bwrap`/netns | none; not used by these files |

## 2. Assets

### 2.1 `assets/countries.json`

Schema (`assets/countries.json:1`):

```json
{"type":"FeatureCollection","features":[
  {"type":"Feature",
   "properties":{"name":"Fiji","code":"FJ"},
   "geometry":{"type":"Polygon|MultiPolygon",
               "coordinates":[ ... ]}}
]}
```

- `properties`: only `name` and `code`; no bbox, id, numeric code, or centroid.
- Coordinate order: `[longitude, latitude]`, decimal degrees.
- `Polygon`: `[[ [lon,lat], ... ]]`; ring 0 outer, later rings holes.
- `MultiPolygon`: `[[[ [lon,lat], ... ]]]`.
- Rings are closed (`first == last`).
- No simplification metadata; coordinates are Natural Earth 1:110m.
- One line, 247.9 KB (directory listing).
- Feature count 177: 148 `Polygon`, 29 `MultiPolygon`.
- Polygon parts 288; rings 289; all 289 closed.
- Exactly one hole: South Africa (Lesotho). Code ignores holes for painting, honors holes in `countryAt` and estimation.
- Points: 10,654 coordinate pairs (21,308 numbers).
- Per feature: mean 60.19 points, min 7, max 794 (Canada). Top: Canada 794, Antarctica 661, Russia 625, USA 447, Indonesia 250, Australia 241.
- Max single ring: 556 points.
- Dataset bbox: lon `−180..180`, lat `−90..83.64513`.
- Codes all match `/^[A-Z]{2}$/`; min `AE`, max `ZW`; no `-99`.
- Duplicate codes: `CY` (Northern Cyprus + Cyprus), `SO` (Somalia + Somaliland). Consequences: both features highlight for that code; `countryCentre` returns the first matching feature; `browseCountry` filters stations by code only.
- Feature order is dataset order, not alphabetical: Fiji first, Tanzania second (`assets/countries.json:1`).

Runtime handling:
- host loads file, parses `FeatureCollection`, assigns `.features`; parse error sets `countries=[]` and `fetchError="Map data could not be loaded"` (`RadioAtlas.qml:917-928`).
- Globe prepares geometry on assignment (`Globe.qml:581-585`).

### 2.2 `assets/country-search.json`

- Flat object; no nested fields.
- 519 entries; 521 lines; 10.2 KB.
- Key: trimmed lowercase name or 2-letter code.
- Value: uppercase 2-letter Radio Browser country code.
- Includes every `properties.name` from `countries.json` lowercased, and every code as a lowercase key mapping to itself (`tests/search.test.mjs:77-85`).
- Aliases: `"great britain":"GB"` (line 175), `"uk":"GB"` (484), `"united kingdom":"GB"` (488), `"united states":"US"` (490), `"usa":"US"` (495).
- Examples: `"ad":"AD"`, `"afghanistan":"AF"`.
- Used by host for local preview search and by `radio-fetch` for remote country filter (`RadioAtlas.qml:20-27,452`; `radio-fetch:316-327`).
- Missing/invalid file: QML falls back to `{}` and logs warning; fetch falls back to `country=$query` and logs diagnostic (`RadioAtlas.qml:21-27`; `tests/search.test.mjs:86-99`).

### 2.3 Provenance

`assets/NOTICE.md:1-15`:
- `countries.json` derived from Natural Earth 1:110m Admin 0 Countries; public domain; source `https://www.naturalearthdata.com/`.
- `country-search.json` combines Radio Browser country directory retrieved `2026-09-29` with labels in `countries.json` plus aliases `USA`, `United States`, `UK`, `Great Britain`; excludes entries without name or 2-letter code; offline snapshot; source `https://de1.api.radio-browser.info/json/countries`.

## 3. RadioModel.js

No ES module exports; all functions/vars are module globals imported as `RadioModel` (`Globe.qml:2`; `RadioAtlas.qml:2`).

### 3.1 Globals

| Name | Value/meaning | Line |
|---|---|---:|
| `radians` | `π/180` | 1 |
| `degrees` | `180/π` | 2 |
| `estimatedLocationCache` | per `code:key` estimate cache | 3 |
| `estimatedRegionCache` | per-code largest polygon/bbox cache | 4 |
| `estimatedFeatures` | identity guard for cache invalidation | 5 |
| `maximumSelectionBytes` | `4194304` (4 MiB) | 6 |

Cache invalidation is array identity: new `countries` array resets both caches (`RadioModel.js:337-345`).

### 3.2 Every function

| Function | Behavior | Line |
|---|---|---:|
| `clamp(v,min,max)` | `max(min,min(max,v))` | 8-10 |
| `wrapLongitude(v)` | `((v+180)%360 +360)%360 −180` | 12-16 |
| `limitKineticVelocity(x,y,max)` | zero on invalid/nonpositive; scale vector to max speed; returns `{x,y,speed}` | 18-31 |
| `kineticLaunchVelocity(x,y,min,max)` | limit, then zero/`active=false` below min | 33-41 |
| `kineticReleaseVelocity(nx,ny,sx,sy,age,maxAge)` | pick sampled velocity only if fresh, faster, aligned; else native | 43-68 |
| `advanceKineticRotation(state,dt,opts)` | constant-deceleration step, sensitivity scaling, lat clamp, axis stop; returns `{longitude,latitude,velocityX,velocityY,active}` | 70-134 |
| `project(lat,lon,cLat,cLon)` | unit orthographic vector `{x,y,z}` | 136-150 |
| `unproject(nx,ny,cLat,cLon)` | inverse; `null` outside unit disk | 152-168 |
| `pointInRing(lon,lat,ring)` | ray-cast, `<` comparison, epsilon denominator guard | 170-184 |
| `pointInPolygon(lon,lat,polygon)` | outer ring inside and no hole inside | 186-194 |
| `countryAt(features,lat,lon)` | first matching feature properties; `null` if none | 196-210 |
| `countryCentre(features,code)` | largest polygon centroid; first feature with code; dateline-continuous ring; wrap lon | 212-271 |
| `countryEstimateRegion(features,code)` | largest polygon + its bbox; preserves holes; first matching feature only | 273-335 |
| `estimatedCountryLocation(features,code,key)` | deterministic rejection sample in region; 96 tries; fallback centroid | 337-384 |
| `stationPosition(station,w,h,scale,cLat,cLon)` | project, reject `z<0`, screen `{x,y,z}` | 386-396 |
| `nearestVisibleStation(stations,cLat,cLon,excluded,w,h,scale)` | max-depth visible station; viewport filter if w/h/scale valid; fallback excluded | 398-441 |
| `stationAt(stations,x,y,w,h,scale,cLat,cLon,hitRadius)` | nearest projected station within radius; no visibility cull; default 12 | 443-459 |
| `mergeGeoStations(primary,secondary,countries)` | merge with replacement, cap 5500; estimate null coords; mark `estimatedLocation`; skip if no estimate | 461-481 |
| `combineStations(groups,max,replaceDuplicates)` | uuid dedupe; first occurrence wins; later group replaces if flag; cap | 483-504 |
| `mergeStations(primary,secondary,max)` | `combineStations(...,true)` | 506-508 |
| `prioritizeStations(priority,fallback,max)` | `combineStations(...,false)`; priority group wins duplicates | 510-512 |
| `searchStations(stations,query,max,countryNames)` | exact country key else field substring; cap default 150 | 514-546 |
| `stationsForCountry(stations,code,max)` | exact uppercase countryCode; cap 150 | 548-560 |
| `utf8Length(text)` | UTF-8 byte count; surrogate pairs 4; lone surrogates 3 | 562-576 |
| `stationWindow(stations,uuid,max)` | cyclic window centered on uuid; halve until JSON bytes ≤4 MiB; `[]` if impossible | 578-593 |
| `compactTags(tags,max)` | split comma, clean, unique, join `" · "` | 595-606 |
| `cleanText(value)` | strip control/zero-width/bidi/BOM, collapse spaces, trim | 608-616 |
| `trackParts(rawTitle,stationName)` | strip separators, remove station-name prefix when exact/separated, split `" - "` into artist/title | 618-629 |
| `joinParts(parts)` | clean, trim separators, unique, join `" · "` | 631-638 |
| `stationMeta(station)` | `countryCode · codec · bitrate kbps` | 640-644 |
| `stationDetails(station,tagLimit)` | meta + tags | 646-650 |
| `indexByUuid(stations,uuid)` | strict `===` linear search; `-1` | 652-656 |

### 3.3 Station data model

From `radio-fetch:60-90` normalization (Radio Browser fields → station fields):

| Field | Source | Constraint |
|---|---|---|
| `uuid` | `stationuuid` | compact, max 64; must be nonempty |
| `name` | `name` | clean; max 160; empty → `"Unknown station"` |
| `url` | `url_resolved` else `url` | compact, max 2048; must match `^https?://` |
| `homepage` | `homepage` | compact, max 2048 |
| `favicon` | `favicon` | compact, max 2048 |
| `country` | `country` | clean, max 100 |
| `countryCode` | `countrycode` | clean, max 2, uppercase |
| `state` | `state` | clean, max 100 |
| `language` | `language` | clean, max 120 |
| `tags` | `tags` | clean, max 500 |
| `codec` | `codec` | clean, max 32 |
| `bitrate` | `bitrate` | number or 0 |
| `votes` | `votes` | number or 0 |
| `clicks` | `clickcount` | number or 0 |
| `latitude` | `geo_lat` | number or null; reject outside `−90..90` |
| `longitude` | `geo_long` | number or null; reject outside `−180..180` |
| `estimatedLocation` | derived | `true` only for generated coordinates (`RadioModel.js:461-481`) |

Station objects are plain JS objects; extra fields (favorites/recent metadata) pass through. Globe treats `latitude/longitude === null` as missing; `0` is valid.

### 3.4 Merge, dedupe, ordering

- `combineStations` key is `"$" + row.uuid`; **case-sensitive**, no UUID normalization.
- First group order preserved.
- `mergeStations`: a duplicate in a later group replaces the earlier object at the same index (fresh metadata wins).
- `prioritizeStations`: first group wins; fallback duplicates dropped.
- When the cap is reached, later unseen rows are skipped; duplicates after cap are not tracked.
- No sorting function exists. `RadioModel` never sorts. Order is input order after merge/dedupe.
- `mergeGeoStations` cap `5500`; host world list cap `5000` (`RadioAtlas.qml:55,116`); search cap `150`; country cap `150` in model / `500` in host; random fetch `60`; playlist window `500`.

Remote-side ordering/dedupe (`radio-fetch`):
- normalize response: dedupe by `uuid`, keep first, slice 500 (`radio-fetch:90-96`).
- world: Radio Browser `order=clickcount&reverse=true`, limit 500 (`radio-fetch:206-214`).
- search: three requests merged with `jq -s 'add'`, then normalize/dedupe; first occurrence wins, so name results precede country then tag (`radio-fetch:329-363`).
- random: filter mappable, prefer non-excluded, `shuf`, emit array (`radio-fetch:178-200`).

### 3.5 Search matching

`searchStations` (`RadioModel.js:514-546`):

1. `query.trim().toLowerCase()`; empty → `[]`.
2. `countryNames[wanted]` exact key lookup.
3. If value is a string code:
   - include every station with `countryCode.toUpperCase() === code`, in array order;
   - do **not** match name/country/state/language/tags/codec for those.
4. Else substring (`indexOf >= 0`) over:
   `name`, `country`, `countryCode`, `state`, `language`, `tags`, `codec`.
5. First matching field adds the station; cap `maximum` default `150`.

Consequences:
- `"us"` resolves to `US`, so returns US stations, not names containing “us”.
- `"Germany"` resolves to `DE`.
- `"TÜRKIYE"` lowercases to `"türkiye"`; key exists.
- `"United"` has no exact country key → substring over country/name fields.
- No ranking, tokenization, fuzzy matching, accent folding beyond JS `toLowerCase`, or dedupe (lists are already unique).
- Country names map is exact whole-string only; no prefix matching.

QML preview searches `worldStations` only; remote search then replaces with server results (`RadioAtlas.qml:452`; `radio-fetch:316-363`).

### 3.6 Queue window

`stationWindow` (`RadioModel.js:578-593`):
- `limit = min(rows.length, max(1, maximum||500))`.
- `before = floor((limit−1)/2)`.
- `start = (index − before + rows.length) % rows.length`.
- output is `limit` cyclic rows from `start`.
- serialize with `JSON.stringify`, measure UTF-8 bytes + 1; if > `4,194,304`, halve `limit`; if `limit===1` still too large → `[]`.
- `[]` if uuid not found.

Host use:
- scope `world`/`results` writes this window (max 500) to play-selection file; player uses scope `"selection"` (`RadioAtlas.qml:597-603,571-586`).
- selection file must have 1..500 rows and ≤4 MiB; double path assignment forces FileView rewrite.
- player reads `$XDG_RUNTIME_DIR/omarchy-radio-atlas/playlist.json`, max 4 MiB, max 500 rows (`radio-player:12,242-260`).

### 3.7 Country estimate for missing coordinates

Only when `latitude === null || longitude === null` (`RadioModel.js:461-481`).

Region (`RadioModel.js:273-335`):
- first feature matching uppercase code.
- choose polygon with largest absolute shoelace area.
- dateline-adjust longitudes relative to previous point.
- bbox over outer ring of chosen polygon.
- preserve holes in polygon for point test.

Sampling (`RadioModel.js:337-384`):
- cache key `"$"+CODE+":"+(key||CODE)`; `key` is station uuid.
- seed = FNV-1a 32-bit over key: start `2166136261`; per char `seed ^= charCode; seed = Math.imul(seed,16777619)`; `>>>0`.
- LCG: `seed = (Math.imul(seed,1664525)+1013904223) >>> 0`; `random = seed/2^32`.
- up to `96` uniform samples in bbox; accept if `pointInPolygon` (holes excluded).
- on failure fallback `countryCentre`; if none, station omitted.
- deterministic per `(code, uuid)`; different uuid → different location.
- same uuid with changed country geometry changes location because feature-array identity invalidates cache.
- estimated object copies all fields and sets `estimatedLocation=true`.

Tests: South Africa estimates avoid Lesotho; coordinates stay inside bbox; dataset replacement invalidates caches (`tests/model.test.mjs:301-340`).

### 3.8 Formatting helpers

- `cleanText` regex: `[\u0000-\u001f\u007f-\u009f\u00ad\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]`; collapse `\s+`; trim (`RadioModel.js:608-616`).
- `trackParts`: strip leading `[\s:|\-–—·]`; remove station prefix only when whole title or followed by `(\s+[-–—|·:/]\s+|\s*[:|·]\s*)`; split on `^(.+?)\s+[-–—]\s+(.+)$` (`RadioModel.js:618-629`).
- `stationMeta`: country code, codec, bitrate if >0, joined `" · "` (`RadioModel.js:640-644`).
- `stationDetails`: meta plus up to `tagLimit` tags (`RadioModel.js:646-650`).

## 4. Performance techniques and limits

Measured by repo (`docs/globe-performance.md:1-20`; `.github/pr-evidence/globe-brushes.json:1-20`):
- 800×600, 177 countries, 5000 synthetic stations, Qt 6.12, i5-14400F, software/offscreen.
- 60 warmup frames + 180 measured per view per process; 5 runs/version; 900 frames/view.
- Mean paint-handler times, before → after:
  - world 1×: `4.107 → 3.791 ms` (−7.7%)
  - regional 3×: `2.700 → 2.512 ms` (−7.0%)
  - deep 12×: `2.400 → 2.317 ms` (−3.5%)
  - marker portion: `2.171 → 1.844 ms` (−15.0%)
- p95 4–8 ms; tail latency not claimed to improve.
- 16 complete renders byte-identical across 8 views, dark/light, poles, dateline, deep zoom.
- Style writes: 5000 markers + 2 active → 5 fill-style writes; 100 countries + 1 active → 9 style writes.

Techniques:
- Geometry prepared once on data change: unit vectors for countries/grid/stations (`Globe.qml:216-278`).
- Country projected arrays preallocated and reused each frame; no per-point allocation (`Globe.qml:224-225,345-360`).
- Camera trig computed once per paint, not per vertex (`Globe.qml:316-324,440-449`).
- Color conversions hoisted out of loops; styles restored only around active items (`Globe.qml:325-330,347-355,465-470`).
- Radial gradient cached by center/radius/color key (`Globe.qml:514-520`).
- Two-stage marker cull: hemisphere `depth<0`, then viewport + 12 px margin (`Globe.qml:454-465`).
- Canvas `Cooperative` avoids a separate canvas thread/commit, but still CPU rasterization (`Globe.qml:637`).
- Hit testing reuses screen positions from paint; no reprojection per mouse move (`Globe.qml:544-559`).
- No country bbox/frustum culling: every country point is projected every frame (10,654 points).
- No LOD: full 110m geometry at all zooms; no simplification.
- Country hit test and landing search are linear scans.
- Caches (`estimatedLocationCache`) unbounded per dataset; only reset when the array identity changes.
- Canvas rain: the benchmark measures JS paint-handler time only; excludes QPainter rasterization, texture upload, compositor, input latency. It is not FPS.
- Marker positions are stale until the next paint; inputs immediately after data changes can hit old positions.
- Rendering full country polygons at 60 fps during inertia is the likely GDI bottleneck. Prefer caching static country paths per camera state only if rotation stops; during rotation, project/draw per frame.

Benchmark implementation (`tests/benchmark-globe.py:25-103`):
- Rewrites `paintGlobe` with `Date.now()` instrumentation; buckets `prepare`, `grid`, `countries`, `signals`, `total`.
- Runs `qmltestrunner -platform offscreen`, `QT_QUICK_BACKEND=software`, `QML_XHR_ALLOW_FILE_READ=1`.
- Scenarios: world `(scale=1, lat=18, lon=−20)`, regional `(3,40,10)`, deep `(12,40,10)`.
- 5000 stations: lat `((i*37)%17000)/100−85`, lon `((i*67)%36000)/100−180`.
- 60 warmup + 180 measured frames; output JSON with SHA-256, CPU, backend, counts.

## 5. Rust/GDI reimplementation pseudocode

### 5.1 Data layout

```rust
struct Vec3 { x: f64, y: f64, z: f64 } // unit sphere, world space
struct Ring { world: Vec<Vec3> }
struct Country { code: [u8;2], rings: Vec<Ring> } // outer ring only, as Qt
struct Marker {
    station_idx: usize,
    world: Vec3,
    screen: (f32, f32),
    depth: f32,
    visible: bool, // last paint; used by hit test
}
```

Precompute `world` at load. Keep country order. Keep search map `HashMap<String,[u8;2]>`.

### 5.2 Project / unproject

```rust
fn project(p: Vec3, sin_lat0: f64, cos_lat0: f64,
           sin_lon0: f64, cos_lon0: f64, cx: f64, cy: f64, r: f64)
    -> (f64, f64, f64) {
    let horizontal = p.x*cos_lon0 + p.y*sin_lon0;
    let px = p.y*cos_lon0 - p.x*sin_lon0;
    let py = cos_lat0*p.z - sin_lat0*horizontal;
    let depth = sin_lat0*p.z + cos_lat0*horizontal;
    (cx + px*r, cy - py*r, depth)
}

fn unproject(x: f64, y: f64, cx: f64, cy: f64, r: f64,
             lat0_deg: f64, lon0_deg: f64) -> Option<(f64,f64)> {
    let nx = (x-cx)/r;
    let ny = -(y-cy)/r;
    let rho2 = nx*nx + ny*ny;
    if rho2 > 1.0 { return None; }
    let z = (1.0-rho2).sqrt();
    let phi0 = lat0_deg.to_radians();
    let (sp0, cp0) = phi0.sin_cos();
    let lat = (ny*cp0 + z*sp0).asin().to_degrees();
    let lon = (lon0_deg.to_radians()
              + (nx).atan2(z*cp0 - ny*sp0)).to_degrees();
    Some((lat, wrap_lon(lon)))
}
```

### 5.3 Frame paint

```
R = min(w,h)*0.44*scale
(cx,cy) = (w/2,h/2)
sin/cos of camera
fill background
draw cached sphere gradient
set clip ellipse(cx,cy,R-0.5)

for parallel in parallels: project, break at depth<0, stroke alpha .18
for meridian in meridians: same

for country in countries:
    style = active ? (accent .38/.95, 1.5) : (land .9/outline .34, .7)
    for ring in country.rings:
        project all into scratch
        hidden = first index depth<0
        if hidden < 0: closed path fill+stroke
        else: horizon-clipped path fill+stroke
    restore style if active

for marker in markers:
    project;; visible = depth>=0
    if !visible skip
    screen = ...
    visible = center within [-12,w+12]×[-12,h+12]
    if !visible skip
    draw circle radius selected?4.2 : highlighted?3.7 : 1.7+depth*1.25
    alpha selected/highlighted?1 : .42+depth*.48
    draw ring if selected/highlighted

restore clip
stroke sphere outline
```

### 5.4 Horizon-clipped ring fill

```
fn draw_ring(points: &[Vec3], sin_lat0, cos_lat0, sin_lon0, cos_lon0,
             cx, cy, r) -> Vec<PathPart> {
    // 1. project; find first depth < 0
    // 2. if none: return closed polygon
    // 3. walk cyclically from hidden index
    let mut drawing = false;
    let mut start_angle = 0.0;
    for step in 1..=n {
        let j = (hidden + step) % n;
        let prev_vis = prev_depth >= 0.0;
        let cur_vis = depth[j] >= 0.0;

        if !prev_vis && cur_vis {
            let t = prev_depth / (prev_depth - depth[j]);
            let (ex,ey) = lerp(prev_screen, cur_screen, t);
            let (ex,ey) = normalize_on_circle(ex - cx, -(ey - cy)); // screen->projected
            start_angle = (-ey).atan2(ex);
            begin_path(); move_to(cx+ex*r, cy-ey*r);
            line_to(cur_screen);
            drawing = true;
        } else if prev_vis && cur_vis && drawing {
            line_to(cur_screen);
        } else if prev_vis && !cur_vis && drawing {
            let t = prev_depth / (prev_depth - depth[j]);
            let (lx,ly) = ...;
            let (lx,ly) = normalize_on_circle(...);
            let end_angle = (-ly).atan2(lx);
            line_to(cx+lx*r, cy-ly*r);
            stroke_path();                 // coast only
            arc(cx,cy,r,end_angle,start_angle, ccw = sweep>PI);
            close_path();
            fill_path_winding();
            drawing = false;
        }
        prev = j;
    }
}
```

Implementation note: Qt fills the limb cap by adding the arc to the coast path. In GDI+ either:
- `GraphicsPath::AddArc` with degrees (GDI+ angles are clockwise, y-down) and `FillPath(FillModeWinding)`, or
- sample the arc every ≤2° into line segments and close; easier to make identical.
- Draw the coast stroke first, then fill the cap, so the cap covers the inner half of the coast stroke as Qt does.

### 5.5 Marker draw / cull

```
for each marker:
    (sx,sy,depth) = project(m.world)
    m.depth = depth
    m.visible = depth >= 0
    if !m.visible: continue
    m.screen = (sx,sy)
    m.visible = sx>=-12 && sx<=w+12 && sy>=-12 && sy<=h+12
    if !m.visible: continue
    radius = selected ? 4.2 : highlighted ? 3.7 : 1.7 + depth*1.25
    alpha  = selected||highlighted ? 1.0 : 0.42 + depth*0.48
    fill circle (accent if active else signal)
    if selected: stroke circle r=8.5, alpha .72, width 1.2
    if highlighted: stroke circle r=7.5, alpha .92, width 1.4
```

### 5.6 Hit test

Station:

```
fn station_at(x,y) -> Option<usize> {
    let mut best = None; let mut best_d2 = 12.0*12.0;
    for m in markers {
        if !m.visible { continue }
        let dx = m.screen.0-x; let dy = m.screen.1-y;
        let d2 = dx*dx+dy*dy;
        if d2 > best_d2 { continue }
        best = Some(m.station_idx);
        best_d2 = d2; // ties -> later wins
    }
    best
}
```

If marker positions may be stale, project all markers before input (no cull) or keep a dirty flag and reproject on demand.

Country:

```
fn country_at(lat,lon) -> Option<(code,name)> {
    for f in features {
        for poly in f.polygons {
            if !point_in_ring(lon,lat,&poly[0]) { continue }
            let mut hole = false;
            for h in &poly[1..] { if point_in_ring(lon,lat,h) { hole=true; break } }
            if !hole { return Some((f.code,f.name)) }
        }
    }
    None
}
```

`point_in_ring`:

```
inside=false
j=n-1
for i in 0..n {
    let (xi,yi)=(ring[i][0],ring[i][1]);
    let (xj,yj)=(ring[j][0],ring[j][1]);
    if (yi>lat) != (yj>lat) {
        let denom = if (yj-yi)==0 { 1e-12 } else { yj-yi };
        if lon < (xj-xi)*(lat-yi)/denom + xi { inside = !inside }
    }
    j=i
}
inside
```

Order: station first; only if no station, country; ignore code `"-99"`.

### 5.7 Kinetic / zoom

```
fn advance(lon,lat,vx,vy,dt,scale) -> State {
    let speed = (vx*vx+vy*vy).sqrt();
    if speed <= 0.0 || dt <= 0.0 { return {lon:wrap(lon),lat,vx,vy,active:speed>0.0} }
    let t = dt.min(speed/1800.0);
    let next = (speed - 1800.0*t).max(0.0);
    let dist = (speed+next)*t/2.0;
    let ux = vx/speed; let uy = vy/speed;
    let mut nlon = wrap(lon - ux*dist*0.22/scale);
    let mut nlat = (lat + uy*dist*0.18/scale).clamp(-78.0,78.0);
    let mut nvx = ux*next; let mut nvy = uy*next;
    if nlat >= 78.0 && nvy > 0.0 { nvy = 0.0 }
    if nlat <= -78.0 && nvy < 0.0 { nvy = 0.0 }
    // wrap nlat? no; clamp only
    State { lon:nlon, lat:nlat, vx:nvx, vy:nvy,
            active:(nvx*nvx+nvy*nvy).sqrt() > 1e-9 }
}
```

Zoom animation:
```
t = clamp(elapsed/180ms,0,1)
eased = 1 - (1-t)^3
scale = from + (to-from)*eased
```

Wheel: `factor = exp(wheel_delta / 720)`, where Win32 `GET_WHEEL_DELTA_WPARAM` is 120/notch, same scale as Qt `angleDelta.y`.

Release velocity:
```
native = centroid.velocity; sample = ema
if sample_age in [0,100ms]
   && speed(sample) > speed(native)
   && (speed(native)==0 || dot(native,sample)>0)
then use sample else native
then cap to 2400; if speed < 120 no launch
```

### 5.8 GDI/layered rendering notes

- Create a 32-bit top-down DIB (`BI_RGB`, 32bpp) sized to the panel; select into memory DC.
- Use GDI+ `Graphics` on that DC with `SmoothingModeAntiAlias` for polygons, circles, gradients. GDI+ is system-provided (`gdiplus.dll`), no admin.
- Alpha: draw with ARGB colors; before `UpdateLayeredWindow`, premultiply RGB by alpha (or use `AlphaBlend`/`BLENDFUNCTION` with `AC_SRC_ALPHA` and a premultiplied DIB).
- For the popup: `WS_POPUP`, `WS_EX_LAYERED|WS_EX_TOOLWINDOW`, `SetWindowPos` to taskbar edge, `ShowWindow(SW_SHOWNOACTIVATE)`, dismiss on focus loss; no admin.
- For the taskbar widget: separate small layered window; draw only status/icon; keep the globe in the popup to avoid 60 Hz work on taskbar.
- Repaint only on change; for kinetic/zoom use a 60 Hz timer and `DwmFlush` outside the paint.
- Cache the sphere gradient as a radial texture keyed by diameter/color; Qt recomputes only when key changes.
- Use nonzero/winding fill (`FillModeWinding`) to match Qt Canvas.
- Clip grid/countries/markers to the ellipse before drawing (`Graphics::SetClip`).
- Convert Qt logical px to device px once; keep math in device px to avoid scaling per vertex.
- If GDI+ path building for 10.6k points is too slow, consider Direct2D geometry/realization or preproject country rings into reusable vertex buffers; do not simplify at deep zoom unless adding an LOD.

## 6. Port checklist / risks

1. Keep `centreLatitude`, `centreLongitude`, `globeScale` as the only camera state; wrap lon, clamp lat ±78.
2. Port `project`/`unproject` exactly; test round-trip (`tests/model.test.mjs:116-123`).
3. Country draw: outer ring only; horizon cap; nonzero fill; active style.
4. Marker draw: depth cull + 12 px margin; selected/highlighted precedence.
5. Input: incremental drag delta; per-event sensitivity; no total-delta accumulation.
6. Flick: 120 floor, 2400 cap, 1800 decel, 100 ms sample age, 250 ms sample window, 0.1 s frame guard.
7. Landing: max-depth visible station, exclude selected, fallback selected.
8. Search: exact country key first, then field substring; cap 150.
9. Queue: cyclic `stationWindow`, 4 MiB UTF-8 cap, 500 rows.
10. Assets: 177 features / 10,654 points / 519 country keys; embed as binary or compressed resource.
11. Risks: GDI+ per-frame 10.6k-point path cost; alpha premultiplication; DPI; antialias differences; stale marker hit positions; dateline country hit test; South Africa hole ignored when painting; duplicate CY/SO codes; `Qt.lighter/darker` HSV semantics.

Skipped: no code or raster benchmark was run (read-only role); the GDI+ cost estimate is structural, not measured.