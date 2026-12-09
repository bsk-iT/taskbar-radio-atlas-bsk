//! Globe state, input and geometry: a port of the original's `Globe.qml` (docs/spec/globe.md §1).
//! Drawing lives in `globe_paint`; everything here is plain math so it can be tested.
//! Coordinates are device-independent pixels with the origin at the globe area's top-left corner.

use std::f64::consts::PI;
use std::time::Instant;

use crate::geo::{self, Country, KineticOptions, KineticState};
use crate::model::Station;

pub const HIT_RADIUS: f64 = 12.0;
const MINIMUM_SCALE: f64 = 0.72;
const MAXIMUM_SCALE: f64 = 24.0;
const LONGITUDE_SENSITIVITY: f64 = 0.22;
const LATITUDE_SENSITIVITY: f64 = 0.18;
const LATITUDE_LIMIT: f64 = 78.0;
const LAUNCH_SPEED: f64 = 120.0;
const MAXIMUM_SPEED: f64 = 2400.0;
const DECELERATION: f64 = 1800.0;
const MAXIMUM_FRAME: f64 = 0.1;
const MAXIMUM_SAMPLE_AGE: f64 = 0.1;
const SAMPLE_WINDOW: f64 = 0.25;
const ZOOM_DURATION: f64 = 0.18;
const MARKER_MARGIN: f64 = 12.0;
/// Viewport margin for polygon clipping: wider than any stroke, so cut edges stay off screen.
const CLIP_MARGIN: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

pub fn world(latitude: f64, longitude: f64) -> Vec3 {
    let (sin_lat, cos_lat) = latitude.to_radians().sin_cos();
    let (sin_lon, cos_lon) = longitude.to_radians().sin_cos();
    Vec3 { x: cos_lat * cos_lon, y: cos_lat * sin_lon, z: sin_lat }
}

/// One frame's projection: camera trigonometry computed once (globe.md §1.2).
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub cx: f64,
    pub cy: f64,
    pub radius: f64,
    pub width: f64,
    pub height: f64,
    sin_lat: f64,
    cos_lat: f64,
    sin_lon: f64,
    cos_lon: f64,
}

impl View {
    pub fn new(camera: Camera, width: f64, height: f64) -> Self {
        let (sin_lat, cos_lat) = camera.latitude.to_radians().sin_cos();
        let (sin_lon, cos_lon) = camera.longitude.to_radians().sin_cos();
        Self {
            cx: width / 2.0,
            cy: height / 2.0,
            radius: width.min(height) * 0.44 * camera.scale,
            width,
            height,
            sin_lat,
            cos_lat,
            sin_lon,
            cos_lon,
        }
    }

    /// Unit-disc coordinates (y up) and depth; depth >= 0 is the visible hemisphere.
    pub fn rotate(&self, v: Vec3) -> (f64, f64, f64) {
        let horizontal = v.x * self.cos_lon + v.y * self.sin_lon;
        (
            v.y * self.cos_lon - v.x * self.sin_lon,
            self.cos_lat * v.z - self.sin_lat * horizontal,
            self.sin_lat * v.z + self.cos_lat * horizontal,
        )
    }

    pub fn screen(&self, x: f64, y: f64) -> (f64, f64) {
        (self.cx + x * self.radius, self.cy - y * self.radius)
    }

    /// The clip circle (radius − 0.5) leaves part of the area uncovered, so content must be masked.
    pub fn needs_clip(&self) -> bool {
        self.radius - 0.5 < self.cx.hypot(self.cy)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub latitude: f64,
    pub longitude: f64,
    pub scale: f64,
}

/// An outer ring on the unit sphere plus its axis-aligned bounds, for whole-ring culling.
struct Ring {
    points: Vec<Vec3>,
    min: [f64; 3],
    max: [f64; 3],
}

impl Ring {
    fn new(points: Vec<Vec3>) -> Self {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for v in &points {
            for (i, c) in [v.x, v.y, v.z].into_iter().enumerate() {
                min[i] = min[i].min(c);
                max[i] = max[i].max(c);
            }
        }
        Self { points, min, max }
    }

    /// Range of `axis · p` over the bounding box: a conservative bound for every ring point.
    fn bounds(&self, axis: [f64; 3]) -> (f64, f64) {
        let (mut low, mut high) = (0.0, 0.0);
        for (i, a) in axis.into_iter().enumerate() {
            let (lo, hi) = if a >= 0.0 { (self.min[i], self.max[i]) } else { (self.max[i], self.min[i]) };
            low += a * lo;
            high += a * hi;
        }
        (low, high)
    }
}

/// A country's outer rings only, like the original (holes ignored when painting).
pub struct Shape {
    pub code: String,
    rings: Vec<Ring>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marker {
    /// Index into the globe's stations.
    pub station: usize,
    world: Vec3,
    pub screen: (f64, f64),
    pub depth: f64,
    /// From the last layout: in the visible hemisphere and within 12 px of the area.
    pub visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathPoint {
    pub x: f32,
    pub y: f32,
    /// The edge that ends at this point is stroked (coastlines yes, limb arcs and cuts no).
    pub stroked: bool,
}

/// Reusable path buffers: figures as point spans, built without per-frame allocation.
#[derive(Default)]
pub struct Figures {
    pub points: Vec<PathPoint>,
    pub spans: Vec<(usize, usize)>,
    projected: Vec<(f64, f64, f64)>,
    polygon: Vec<(f64, f64, bool)>,
    clipped: Vec<(f64, f64, bool)>,
    scratch: Vec<(f64, f64, bool)>,
}

impl Figures {
    pub fn clear(&mut self) {
        self.points.clear();
        self.spans.clear();
    }

    /// Adds a country's visible rings as closed figures: cut at the horizon and capped with the
    /// limb arc (globe.md §1.5, §5.4), then clipped to the area. Clipping is ours: at deep zoom
    /// the projected polygons are many times the window and Direct2D's cost follows their size.
    pub fn add_shape(&mut self, view: &View, shape: &Shape) {
        let direction = [view.cos_lat * view.cos_lon, view.cos_lat * view.sin_lon, view.sin_lat];
        let needs_clip = view.needs_clip();
        for ring in &shape.rings {
            let (near, far) = ring.bounds(direction);
            if far < 0.0 {
                continue;
            }
            // A ring that can reach the horizon keeps its limb cap, which may lie outside its bounds.
            if !needs_clip || near >= 0.0 {
                let (min_x, max_x) = ring.bounds([-view.sin_lon, view.cos_lon, 0.0]);
                let (min_y, max_y) =
                    ring.bounds([-view.sin_lat * view.cos_lon, -view.sin_lat * view.sin_lon, view.cos_lat]);
                let half_w = (view.width / 2.0 + 1.0) / view.radius;
                let half_h = (view.height / 2.0 + 1.0) / view.radius;
                if max_x < -half_w || min_x > half_w || max_y < -half_h || min_y > half_h {
                    continue;
                }
            }
            self.projected.clear();
            self.projected.extend(ring.points.iter().map(|&v| view.rotate(v)));
            match self.projected.iter().position(|p| p.2 < 0.0) {
                None => {
                    self.polygon.clear();
                    for i in 0..self.projected.len() {
                        let (x, y) = view.screen(self.projected[i].0, self.projected[i].1);
                        self.polygon.push((x, y, true));
                    }
                    self.flush_polygon(view);
                }
                Some(hidden) => self.add_cut_ring(view, hidden),
            }
        }
    }

    fn add_cut_ring(&mut self, view: &View, hidden: usize) {
        let n = self.projected.len();
        let mut previous = self.projected[hidden];
        let mut start = 0.0;
        let mut drawing = false;
        for step in 1..=n {
            let current = self.projected[(hidden + step) % n];
            if (previous.2 < 0.0) != (current.2 < 0.0) {
                let ratio = previous.2 / (previous.2 - current.2);
                let x = previous.0 + (current.0 - previous.0) * ratio;
                let y = previous.1 + (current.1 - previous.1) * ratio;
                let length = x.hypot(y);
                if length > 0.0 {
                    let (x, y) = (x / length, y / length);
                    let angle = (-y).atan2(x);
                    let (lx, ly) = view.screen(x, y);
                    if current.2 >= 0.0 {
                        self.polygon.clear();
                        // Incoming edge of the first point is the closing edge: part of the cap.
                        self.polygon.push((lx, ly, false));
                        let (cx, cy) = view.screen(current.0, current.1);
                        self.polygon.push((cx, cy, true));
                        start = angle;
                        drawing = true;
                    } else if drawing {
                        self.polygon.push((lx, ly, true));
                        // Canvas arc from the exit back to the entry, the short way round.
                        let sweep = (start - angle).rem_euclid(2.0 * PI);
                        let signed = if sweep > PI { sweep - 2.0 * PI } else { sweep };
                        let steps = (signed.abs() / 2f64.to_radians()).ceil() as usize;
                        for k in 1..=steps {
                            let a = angle + signed * k as f64 / steps as f64;
                            let (ax, ay) = view.screen(a.cos(), -a.sin());
                            self.polygon.push((ax, ay, false));
                        }
                        self.flush_polygon(view);
                        drawing = false;
                    }
                }
            } else if current.2 >= 0.0 && drawing {
                let (cx, cy) = view.screen(current.0, current.1);
                self.polygon.push((cx, cy, true));
            }
            previous = current;
        }
    }

    fn flush_polygon(&mut self, view: &View) {
        let rect = [-CLIP_MARGIN, -CLIP_MARGIN, view.width + CLIP_MARGIN, view.height + CLIP_MARGIN];
        let polygon = std::mem::take(&mut self.polygon);
        clip_polygon(&polygon, rect, &mut self.clipped, &mut self.scratch);
        self.polygon = polygon;
        if self.clipped.len() >= 3 {
            let start = self.points.len();
            self.points.extend(self.clipped.iter().map(|&(x, y, stroked)| PathPoint {
                x: x as f32,
                y: y as f32,
                stroked,
            }));
            self.spans.push((start, self.points.len()));
        }
    }

    /// Adds a grid line as open polylines: broken behind the horizon (no limb interpolation, like
    /// the original) and where a segment lies wholly beyond one side of the area.
    pub fn add_curve(&mut self, view: &View, curve: &[Vec3]) {
        let rect = [-CLIP_MARGIN, -CLIP_MARGIN, view.width + CLIP_MARGIN, view.height + CLIP_MARGIN];
        let outside = |x: f64, y: f64| [x < rect[0], y < rect[1], x > rect[2], y > rect[3]];
        let mut start = None::<usize>;
        let mut last = (0.0, 0.0);
        for &v in curve {
            let (x, y, depth) = view.rotate(v);
            if depth < 0.0 {
                self.end_line(&mut start);
                continue;
            }
            let (sx, sy) = view.screen(x, y);
            if start.is_some() {
                let (a, b) = (outside(last.0, last.1), outside(sx, sy));
                if (0..4).any(|i| a[i] && b[i]) {
                    self.end_line(&mut start);
                }
            }
            if start.is_none() {
                start = Some(self.points.len());
            }
            self.points.push(PathPoint { x: sx as f32, y: sy as f32, stroked: true });
            last = (sx, sy);
        }
        self.end_line(&mut start);
    }

    fn end_line(&mut self, start: &mut Option<usize>) {
        if let Some(s) = start.take() {
            if self.points.len() - s >= 2 {
                self.spans.push((s, self.points.len()));
            } else {
                self.points.truncate(s);
            }
        }
    }
}

/// Sutherland–Hodgman against `rect` (left, top, right, bottom). Each vertex carries the stroke
/// flag of the edge ending at it; edges created along the rectangle are unstroked.
fn clip_polygon(
    input: &[(f64, f64, bool)],
    rect: [f64; 4],
    output: &mut Vec<(f64, f64, bool)>,
    scratch: &mut Vec<(f64, f64, bool)>,
) {
    output.clear();
    let (mut min_x, mut min_y, mut max_x, mut max_y) =
        (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for &(x, y, _) in input {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    if max_x < rect[0] || max_y < rect[1] || min_x > rect[2] || min_y > rect[3] {
        return;
    }
    output.extend_from_slice(input);
    if min_x >= rect[0] && min_y >= rect[1] && max_x <= rect[2] && max_y <= rect[3] {
        return;
    }
    for side in 0..4 {
        std::mem::swap(output, scratch);
        output.clear();
        let Some(&last) = scratch.last() else { return };
        let inside = |p: &(f64, f64, bool)| match side {
            0 => p.0 >= rect[0],
            1 => p.1 >= rect[1],
            2 => p.0 <= rect[2],
            _ => p.1 <= rect[3],
        };
        let cross = |s: &(f64, f64, bool), e: &(f64, f64, bool)| {
            let t = match side {
                0 => (rect[0] - s.0) / (e.0 - s.0),
                1 => (rect[1] - s.1) / (e.1 - s.1),
                2 => (rect[2] - s.0) / (e.0 - s.0),
                _ => (rect[3] - s.1) / (e.1 - s.1),
            };
            (s.0 + (e.0 - s.0) * t, s.1 + (e.1 - s.1) * t)
        };
        let mut s = last;
        for &e in scratch.iter() {
            match (inside(&s), inside(&e)) {
                (true, true) => output.push(e),
                (true, false) => {
                    let (x, y) = cross(&s, &e);
                    output.push((x, y, e.2));
                }
                (false, true) => {
                    let (x, y) = cross(&s, &e);
                    output.push((x, y, false));
                    output.push(e);
                }
                (false, false) => {}
            }
            s = e;
        }
    }
}

/// Colours of one theme, `0xRRGGBB` (globe.md §1.1, host overrides).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobeTheme {
    pub background: u32,
    pub sphere: u32,
    pub land: u32,
    pub grid: u32,
    pub outline: u32,
    pub signal: u32,
    pub accent: u32,
    pub text: u32,
}

impl GlobeTheme {
    pub const fn dark(accent: u32) -> Self {
        Self {
            background: 0x090a0c,
            sphere: 0x11151a,
            land: 0x283039,
            grid: 0x7d8791,
            outline: 0x9099a3,
            signal: 0xd9dee3,
            accent,
            text: 0xf3f4f5,
        }
    }

    pub const fn light(accent: u32) -> Self {
        Self {
            background: 0xe7e6e1,
            sphere: 0xd2d0ca,
            land: 0xa9aaa6,
            grid: 0x3f454a,
            outline: 0x3c4247,
            signal: 0x202428,
            accent,
            text: 0x202428,
        }
    }
}

/// Qt's `QColor::lighter`: HSV value times `factor`; overflow past white drains saturation.
pub fn lighter(rgb: u32, factor: f64) -> u32 {
    scale_value(rgb, factor)
}

/// Qt's `QColor::darker`: HSV value divided by `factor`.
pub fn darker(rgb: u32, factor: f64) -> u32 {
    scale_value(rgb, 1.0 / factor)
}

fn scale_value(rgb: u32, factor: f64) -> u32 {
    let c = [(rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255].map(|v| v as f64 / 255.0);
    let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    if max == 0.0 {
        return rgb;
    }
    let mut saturation = (max - min) / max;
    let mut value = max * factor;
    if value > 1.0 {
        saturation = (saturation - (value - 1.0)).max(0.0);
        value = 1.0;
    }
    // Hue keeps each channel's relative position between the new minimum and maximum.
    let low = value * (1.0 - saturation);
    let out = c.map(|v| {
        let k = if max > min { (v - min) / (max - min) } else { 1.0 };
        ((low + k * (value - low)) * 255.0).round() as u32
    });
    (out[0] << 16) | (out[1] << 8) | out[2]
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    StationActivated(Box<Station>),
    CountryActivated {
        code: String,
        name: String,
    },
    /// Press, drag, wheel or zoom began: the host hides keyboard selection.
    InteractionStarted,
    PointerMoved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    /// Qt's open hand: the globe can be dragged.
    Open,
    /// Over a station.
    Pointing,
    /// Qt's closed hand: pressed or dragging.
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tooltip {
    pub title: String,
    /// Second, dimmer line: only for a landing on an estimated location.
    pub note: Option<&'static str>,
    /// Landing tooltips take the full width; hover tooltips fit their text.
    pub landing: bool,
    pub anchor: (f64, f64),
}

#[derive(Clone, Copy)]
struct Press {
    start: (f64, f64),
    last: (f64, f64),
    dragging: bool,
}

#[derive(Clone, Copy)]
struct Sample {
    position: (f64, f64),
    at: Instant,
    velocity: (f64, f64),
    velocity_at: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Zoom {
    from: f64,
    to: f64,
    start: Instant,
}

pub struct Globe {
    pub camera: Camera,
    width: f64,
    height: f64,
    countries: &'static [Country],
    shapes: Vec<Shape>,
    grid: Vec<Vec<Vec3>>,
    stations: Vec<Station>,
    markers: Vec<Marker>,
    selected_uuid: String,
    selected: Option<usize>,
    active_country: String,
    highlighted: Option<usize>,
    highlight_position: (f64, f64),
    hovered: Option<usize>,
    hover: (f64, f64),
    hovering: bool,
    press: Option<Press>,
    suppress_tap: bool,
    sample: Option<Sample>,
    velocity: (f64, f64),
    kinetic: bool,
    last_frame: Instant,
    zoom: Option<Zoom>,
    drag_threshold: f64,
}

impl Globe {
    pub fn new(countries: &'static [Country]) -> Self {
        let mut grid = Vec::new();
        for lat in (-60..=60).step_by(30) {
            grid.push((-180..=180).step_by(3).map(|lon| world(lat as f64, lon as f64)).collect());
        }
        for lon in (-150..=180).step_by(30) {
            grid.push((-90..=90).step_by(3).map(|lat| world(lat as f64, lon as f64)).collect());
        }
        let shapes = countries
            .iter()
            .map(|country| Shape {
                code: country.code.to_uppercase(),
                rings: country
                    .polygons
                    .iter()
                    .filter_map(|polygon| polygon.first())
                    .filter(|ring| ring.len() >= 3)
                    .map(|ring| Ring::new(ring.iter().map(|&[lon, lat]| world(lat, lon)).collect()))
                    .collect(),
            })
            .collect();
        Self {
            camera: Camera { latitude: 18.0, longitude: -20.0, scale: 1.0 },
            width: 0.0,
            height: 0.0,
            countries,
            shapes,
            grid,
            stations: Vec::new(),
            markers: Vec::new(),
            selected_uuid: String::new(),
            selected: None,
            active_country: String::new(),
            highlighted: None,
            highlight_position: (0.0, 0.0),
            hovered: None,
            hover: (0.0, 0.0),
            hovering: false,
            press: None,
            suppress_tap: false,
            sample: None,
            velocity: (0.0, 0.0),
            kinetic: false,
            last_frame: Instant::now(),
            zoom: None,
            drag_threshold: 4.0,
        }
    }

    pub fn view(&self) -> View {
        View::new(self.camera, self.width, self.height)
    }
    pub fn size(&self) -> (f64, f64) {
        (self.width, self.height)
    }
    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }
    pub fn grid(&self) -> &[Vec<Vec3>] {
        &self.grid
    }
    pub fn stations(&self) -> &[Station] {
        &self.stations
    }
    pub fn markers(&self) -> &[Marker] {
        &self.markers
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn highlighted(&self) -> Option<usize> {
        self.highlighted
    }
    pub fn active_country(&self) -> &str {
        &self.active_country
    }
    pub fn animating(&self) -> bool {
        self.kinetic || self.zoom.is_some()
    }

    pub fn set_size(&mut self, width: f64, height: f64) {
        self.width = width.max(0.0);
        self.height = height.max(0.0);
        self.update_highlight_position();
    }

    /// The system drag distance (SM_CXDRAG, in DIPs): movement below it is still a tap.
    pub fn set_drag_threshold(&mut self, threshold: f64) {
        self.drag_threshold = threshold.max(1.0);
    }

    pub fn set_stations(&mut self, stations: Vec<Station>) {
        let highlighted_uuid = self.highlighted.map(|i| self.stations[i].uuid.clone());
        self.stations = stations;
        self.markers = self
            .stations
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let (lat, lon) = (s.latitude?, s.longitude?);
                (lat.is_finite() && lon.is_finite()).then(|| Marker {
                    station: i,
                    world: world(lat, lon),
                    screen: (0.0, 0.0),
                    depth: -1.0,
                    visible: false,
                })
            })
            .collect();
        self.hovered = None;
        self.selected = self.find(&self.selected_uuid.clone());
        // Like refreshLandingHighlight: keep the landing station if it is still listed and visible.
        self.highlighted = highlighted_uuid.and_then(|uuid| self.find(&uuid));
        self.update_highlight_position();
    }

    /// The playing or selected station (the host's `playingStation || selectedStation`).
    pub fn set_selected(&mut self, uuid: &str) {
        if uuid != self.selected_uuid {
            self.selected_uuid = uuid.to_owned();
            self.clear_landing();
        }
        self.selected = self.find(uuid);
    }

    pub fn set_active_country(&mut self, code: &str) {
        self.active_country = code.to_uppercase();
    }

    /// The globe stopped being visible (window hidden or minimized): like the original's
    /// `onVisibleChanged`, stop the flick (dropping its landing) and the zoom animation.
    pub fn hidden(&mut self) {
        self.stop_kinetic(true);
        self.zoom = None;
    }

    pub fn focus_coordinate(&mut self, latitude: f64, longitude: f64) {
        if !latitude.is_finite() || !longitude.is_finite() {
            return;
        }
        self.stop_kinetic(true);
        self.zoom = None;
        self.camera.latitude = latitude.clamp(-LATITUDE_LIMIT, LATITUDE_LIMIT);
        self.camera.longitude = geo::wrap_longitude(longitude);
    }

    pub fn focus_country(&mut self, code: &str) {
        if let Some(centre) = geo::country_centre(self.countries, code) {
            self.focus_coordinate(centre.latitude, centre.longitude);
        }
    }

    fn find(&self, uuid: &str) -> Option<usize> {
        (!uuid.is_empty()).then(|| self.stations.iter().position(|s| s.uuid == uuid)).flatten()
    }

    /// Projects the markers for the coming paint; hit tests use these positions, as the
    /// original uses the last paint's.
    pub fn layout(&mut self) {
        let view = self.view();
        for marker in &mut self.markers {
            let (x, y, depth) = view.rotate(marker.world);
            marker.depth = depth;
            marker.visible = depth >= 0.0;
            if !marker.visible {
                continue;
            }
            let (sx, sy) = view.screen(x, y);
            marker.screen = (sx, sy);
            marker.visible = sx >= -MARKER_MARGIN
                && sx <= self.width + MARKER_MARGIN
                && sy >= -MARKER_MARGIN
                && sy <= self.height + MARKER_MARGIN;
        }
        if self.hovering && self.press.is_none() && !self.kinetic {
            self.hovered = self.station_under(self.hover.0, self.hover.1);
        }
    }

    /// Nearest visible marker within 12 px; ties go to the later station.
    pub fn station_under(&self, x: f64, y: f64) -> Option<usize> {
        let mut best = None;
        let mut best_distance = HIT_RADIUS * HIT_RADIUS;
        for marker in self.markers.iter().filter(|m| m.visible) {
            let distance = (marker.screen.0 - x).powi(2) + (marker.screen.1 - y).powi(2);
            if distance <= best_distance {
                best = Some(marker.station);
                best_distance = distance;
            }
        }
        best
    }

    fn activate_at(&mut self, x: f64, y: f64) -> Option<Event> {
        self.clear_landing();
        if let Some(i) = self.station_under(x, y) {
            return Some(Event::StationActivated(Box::new(self.stations[i].clone())));
        }
        let view = self.view();
        let location = geo::unproject(
            (x - view.cx) / view.radius,
            -(y - view.cy) / view.radius,
            self.camera.latitude,
            self.camera.longitude,
        )?;
        let country = geo::country_at(self.countries, location.latitude, location.longitude)?;
        if country.code.is_empty() || country.code == "-99" {
            return None;
        }
        let name = if country.name.is_empty() { &country.code } else { &country.name };
        Some(Event::CountryActivated { code: country.code.to_uppercase(), name: name.clone() })
    }

    pub fn cursor(&self) -> Cursor {
        if self.press.is_some() {
            Cursor::Closed
        } else if self.hovered.is_some() {
            Cursor::Pointing
        } else {
            Cursor::Open
        }
    }

    pub fn tooltip(&self) -> Option<Tooltip> {
        if self.press.is_some() || self.kinetic {
            return None;
        }
        let (index, landing, anchor) = match (self.hovered, self.highlighted) {
            (Some(i), _) => (i, false, self.hover),
            (None, Some(i)) => (i, true, self.highlight_position),
            (None, None) => return None,
        };
        let station = &self.stations[index];
        let title = if landing {
            format!("Pousou perto de · {}", station.name)
        } else if station.estimated_location {
            format!("{} · local aproximado", station.name)
        } else {
            station.name.clone()
        };
        Some(Tooltip {
            title,
            note: (landing && station.estimated_location).then_some("local aproximado"),
            landing,
            anchor,
        })
    }

    pub fn pointer_down(&mut self, x: f64, y: f64) -> Vec<Event> {
        let caught = self.kinetic;
        self.stop_kinetic(true);
        self.zoom = None;
        // Catching a spinning globe must not also activate what lies under the pointer.
        self.suppress_tap = caught;
        self.hovered = None;
        self.hover = (x, y);
        self.press = Some(Press { start: (x, y), last: (x, y), dragging: false });
        vec![Event::InteractionStarted]
    }

    pub fn pointer_move(&mut self, x: f64, y: f64, now: Instant) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved];
        self.hover = (x, y);
        self.hovering = true;
        match self.press {
            Some(mut press) if press.dragging => {
                self.record_sample((x, y), now);
                let delta = (x - press.last.0, y - press.last.1);
                press.last = (x, y);
                self.press = Some(press);
                self.rotate(delta);
            }
            Some(mut press) if (x - press.start.0).hypot(y - press.start.1) >= self.drag_threshold => {
                // Drag starts: its first delta runs from the press point, like Qt's DragHandler.
                let delta = (x - press.last.0, y - press.last.1);
                press.last = (x, y);
                press.dragging = true;
                self.press = Some(press);
                self.stop_kinetic(true);
                self.zoom = None;
                self.suppress_tap = false;
                self.hovered = None;
                self.sample = Some(Sample { position: (x, y), at: now, velocity: (0.0, 0.0), velocity_at: None });
                events.push(Event::InteractionStarted);
                self.rotate(delta);
            }
            _ => self.hovered = if self.kinetic { None } else { self.station_under(x, y) },
        }
        events
    }

    pub fn pointer_up(&mut self, x: f64, y: f64, now: Instant) -> Vec<Event> {
        let Some(press) = self.press.take() else { return Vec::new() };
        self.hover = (x, y);
        if press.dragging {
            if let Some(sample) = self.sample.take() {
                // Windows reports no pointer velocity, so the recent sample is the only source:
                // used when fresh (≤100 ms), as the original does when Qt's estimate is lower.
                let age = sample.velocity_at.map_or(f64::INFINITY, |t| now.saturating_duration_since(t).as_secs_f64());
                let release = geo::kinetic_release_velocity(
                    0.0,
                    0.0,
                    sample.velocity.0,
                    sample.velocity.1,
                    age,
                    MAXIMUM_SAMPLE_AGE,
                );
                self.start_kinetic(release.x, release.y, now);
            }
            return Vec::new();
        }
        if std::mem::take(&mut self.suppress_tap) {
            return Vec::new();
        }
        let events = self.activate_at(x, y).into_iter().collect();
        self.hovered = if self.hovering { self.station_under(x, y) } else { None };
        events
    }

    /// Capture lost mid-gesture: no tap and no flick.
    pub fn pointer_cancel(&mut self) {
        if let Some(press) = self.press.take() {
            if press.dragging {
                self.sample = None;
                self.stop_kinetic(false);
            }
            self.suppress_tap = false;
        }
    }

    pub fn pointer_leave(&mut self) {
        self.hovering = false;
        self.hovered = None;
    }

    /// Mouse wheel, 120 per notch: direct, unanimated zoom by `exp(delta / 720)`.
    pub fn wheel(&mut self, delta: f64) -> Vec<Event> {
        self.stop_kinetic(true);
        self.zoom = None;
        self.suppress_tap = false;
        self.hovered = None;
        self.camera.scale = (self.camera.scale * (delta / 720.0).exp()).clamp(MINIMUM_SCALE, MAXIMUM_SCALE);
        self.update_highlight_position();
        vec![Event::InteractionStarted]
    }

    pub fn zoom_in(&mut self, now: Instant) -> Vec<Event> {
        self.zoom_by(1.5, now)
    }
    pub fn zoom_out(&mut self, now: Instant) -> Vec<Event> {
        self.zoom_by(1.0 / 1.5, now)
    }
    pub fn can_zoom_in(&self) -> bool {
        self.zoom_target() < MAXIMUM_SCALE - 0.001
    }
    pub fn can_zoom_out(&self) -> bool {
        self.zoom_target() > MINIMUM_SCALE + 0.001
    }
    fn zoom_target(&self) -> f64 {
        self.zoom.map_or(self.camera.scale, |z| z.to)
    }

    /// Button zoom: 180 ms ease-out-cubic towards the target, from the current scale.
    fn zoom_by(&mut self, factor: f64, now: Instant) -> Vec<Event> {
        self.stop_kinetic(true);
        self.suppress_tap = false;
        self.hovered = None;
        let target = (self.zoom_target() * factor).clamp(MINIMUM_SCALE, MAXIMUM_SCALE);
        self.zoom = None;
        if (target - self.camera.scale).abs() >= 0.001 {
            self.zoom = Some(Zoom { from: self.camera.scale, to: target, start: now });
        }
        vec![Event::InteractionStarted]
    }

    /// Advances the zoom animation and the flick; true while more frames are needed.
    pub fn tick(&mut self, now: Instant) -> bool {
        if let Some(zoom) = self.zoom {
            let t = (now.saturating_duration_since(zoom.start).as_secs_f64() / ZOOM_DURATION).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            self.camera.scale = zoom.from + (zoom.to - zoom.from) * eased;
            if t >= 1.0 {
                self.zoom = None;
            }
            self.update_highlight_position();
        }
        if self.kinetic {
            let elapsed = now.saturating_duration_since(self.last_frame).as_secs_f64();
            self.last_frame = now;
            if elapsed > MAXIMUM_FRAME {
                // A stalled frame would jump the globe: stop instead, without a landing.
                self.stop_kinetic(true);
            } else if elapsed > 0.0 {
                let step = geo::advance_kinetic_rotation(
                    KineticState {
                        longitude: self.camera.longitude,
                        latitude: self.camera.latitude,
                        velocity_x: self.velocity.0,
                        velocity_y: self.velocity.1,
                        active: true,
                    },
                    elapsed,
                    KineticOptions {
                        deceleration: DECELERATION,
                        scale: self.camera.scale,
                        longitude_sensitivity: LONGITUDE_SENSITIVITY,
                        latitude_sensitivity: LATITUDE_SENSITIVITY,
                        minimum_latitude: -LATITUDE_LIMIT,
                        maximum_latitude: LATITUDE_LIMIT,
                    },
                );
                self.velocity = (step.velocity_x, step.velocity_y);
                self.camera.longitude = step.longitude;
                self.camera.latitude = step.latitude;
                self.update_highlight_position();
                if !step.active {
                    self.finish_kinetic();
                }
            }
        }
        self.animating()
    }

    fn rotate(&mut self, (dx, dy): (f64, f64)) {
        self.camera.longitude =
            geo::wrap_longitude(self.camera.longitude - dx * LONGITUDE_SENSITIVITY / self.camera.scale);
        self.camera.latitude = (self.camera.latitude + dy * LATITUDE_SENSITIVITY / self.camera.scale)
            .clamp(-LATITUDE_LIMIT, LATITUDE_LIMIT);
        self.update_highlight_position();
    }

    fn record_sample(&mut self, position: (f64, f64), now: Instant) {
        let Some(sample) = &mut self.sample else { return };
        let elapsed = now.saturating_duration_since(sample.at).as_secs_f64();
        if elapsed <= 0.0 {
            return;
        }
        let delta = (position.0 - sample.position.0, position.1 - sample.position.1);
        sample.position = position;
        sample.at = now;
        if elapsed > SAMPLE_WINDOW {
            return;
        }
        let velocity = (delta.0 / elapsed, delta.1 / elapsed);
        if !velocity.0.is_finite() || !velocity.1.is_finite() {
            return;
        }
        sample.velocity = if sample.velocity_at.is_some() {
            (sample.velocity.0 * 0.25 + velocity.0 * 0.75, sample.velocity.1 * 0.25 + velocity.1 * 0.75)
        } else {
            velocity
        };
        sample.velocity_at = Some(now);
    }

    fn start_kinetic(&mut self, vx: f64, vy: f64, now: Instant) -> bool {
        let launch = geo::kinetic_launch_velocity(vx, vy, LAUNCH_SPEED, MAXIMUM_SPEED);
        if !launch.active {
            return false;
        }
        self.clear_landing();
        self.hovered = None;
        self.velocity = (launch.x, launch.y);
        self.kinetic = true;
        self.last_frame = now;
        true
    }

    fn stop_kinetic(&mut self, clear_landing: bool) {
        self.kinetic = false;
        self.velocity = (0.0, 0.0);
        if clear_landing {
            self.clear_landing();
        }
    }

    /// The flick stopped by itself: highlight the visible station nearest the centre.
    fn finish_kinetic(&mut self) {
        self.stop_kinetic(false);
        self.hovered = None;
        let found = geo::nearest_visible_station(
            &self.stations,
            self.camera.latitude,
            self.camera.longitude,
            &self.selected_uuid,
            self.width,
            self.height,
            self.camera.scale,
        );
        self.highlighted = found.and_then(|s| self.stations.iter().position(|t| std::ptr::eq(s, t)));
        self.update_highlight_position();
    }

    fn clear_landing(&mut self) {
        self.highlighted = None;
        self.highlight_position = (0.0, 0.0);
    }

    fn update_highlight_position(&mut self) {
        let Some(i) = self.highlighted else { return };
        match geo::station_position(
            &self.stations[i],
            self.width,
            self.height,
            self.camera.scale,
            self.camera.latitude,
            self.camera.longitude,
        ) {
            Some(p) => self.highlight_position = (p.x, p.y),
            None => self.clear_landing(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn station(uuid: &str, latitude: f64, longitude: f64) -> Station {
        Station {
            uuid: uuid.into(),
            name: format!("Radio {uuid}"),
            latitude: Some(latitude),
            longitude: Some(longitude),
            ..Default::default()
        }
    }

    fn globe() -> Globe {
        let mut g = Globe::new(geo::countries());
        g.set_size(1180.0, 760.0);
        g
    }

    /// Screen position of a coordinate at the current camera.
    fn at(g: &Globe, latitude: f64, longitude: f64) -> (f64, f64) {
        let view = g.view();
        let (x, y, _) = view.rotate(world(latitude, longitude));
        view.screen(x, y)
    }

    #[test]
    fn qt_lighter_and_darker() {
        assert_eq!(lighter(0x11151a, 1.7), 0x1d242c);
        assert_eq!(darker(0x11151a, 1.8), 0x090c0e);
        // Light sphere: value overflows, saturation drains to grey-white.
        assert_eq!(lighter(0xd2d0ca, 1.7), 0xffffff);
    }

    #[test]
    fn clipping_keeps_coast_flags_and_drops_cut_edges() {
        let square = [(-50.0, 10.0, true), (50.0, 10.0, true), (50.0, 20.0, true), (-50.0, 20.0, true)];
        let (mut out, mut scratch) = (Vec::new(), Vec::new());
        clip_polygon(&square, [0.0, 0.0, 100.0, 100.0], &mut out, &mut scratch);
        assert!(out.iter().all(|p| p.0 >= 0.0));
        assert_eq!(out.len(), 4);
        // The new edge along x = 0 is the only unstroked one.
        let unstroked: Vec<_> = out.iter().filter(|p| !p.2).collect();
        assert_eq!(unstroked.len(), 1);
        assert_eq!(unstroked[0].0, 0.0);
        clip_polygon(&square, [200.0, 0.0, 300.0, 100.0], &mut out, &mut scratch);
        assert!(out.is_empty());
    }

    #[test]
    fn horizon_cut_rings_stay_on_the_disc_with_an_unstroked_cap() {
        let mut g = globe();
        // Brazil straddles the limb when the camera looks at lon 20.
        g.camera = Camera { latitude: 0.0, longitude: 20.0, scale: 1.0 };
        let view = g.view();
        let mut figures = Figures::default();
        let brazil = g.shapes().iter().find(|s| s.code == "BR").unwrap();
        figures.add_shape(&view, brazil);
        assert!(!figures.spans.is_empty());
        for &(s, e) in &figures.spans {
            let points = &figures.points[s..e];
            assert!(points.iter().all(|p| (p.x as f64 - view.cx).hypot(p.y as f64 - view.cy) <= view.radius + 0.01));
            assert!(points.iter().any(|p| !p.stroked) && points.iter().any(|p| p.stroked));
        }
        // Deep zoom: every figure is clipped to the area plus margin.
        g.camera = Camera { latitude: -15.0, longitude: -50.0, scale: 24.0 };
        let view = g.view();
        figures.clear();
        figures.add_shape(&view, g.shapes().iter().find(|s| s.code == "BR").unwrap());
        assert!(!figures.points.is_empty());
        assert!(figures.points.iter().all(|p| p.x >= -4.01 && p.x <= 1184.01 && p.y >= -4.01 && p.y <= 764.01));
    }

    #[test]
    fn drag_rotates_per_pixel_and_flick_lands_near_a_station() {
        let mut g = globe();
        g.set_stations(vec![station("a", 18.0, -20.0), station("b", 18.0, 30.0)]);
        let t = Instant::now();
        let ms = |n: u64| t + Duration::from_millis(n);
        g.pointer_down(500.0, 300.0);
        g.pointer_move(502.0, 300.0, ms(10)); // below the 4 px threshold: no rotation
        assert_eq!(g.camera.longitude, -20.0);
        g.pointer_move(510.0, 305.0, ms(20)); // drag starts: delta from the press point
        assert!((g.camera.longitude - (-20.0 - 10.0 * 0.22)).abs() < 1e-9);
        assert!((g.camera.latitude - (18.0 + 5.0 * 0.18)).abs() < 1e-9);
        assert_eq!(g.cursor(), Cursor::Closed);
        for i in 1..=5 {
            g.pointer_move(510.0 - 20.0 * i as f64, 305.0, ms(20 + 10 * i));
        }
        assert!(g.pointer_up(410.0, 305.0, ms(75)).is_empty());
        assert!(g.animating() && g.tooltip().is_none());
        let mut now = 75;
        while g.tick(ms(now)) {
            now += 16;
            assert!(now < 5000);
        }
        let landed = g.highlighted().expect("landing highlight");
        let tip = g.tooltip().unwrap();
        assert!(tip.landing && tip.title.starts_with("Pousou perto de · "));
        assert_eq!(tip.title, format!("Pousou perto de · {}", g.stations()[landed].name));
    }

    #[test]
    fn slow_release_and_stalled_frames_do_not_land() {
        let mut g = globe();
        g.set_stations(vec![station("a", 18.0, -20.0)]);
        let t = Instant::now();
        let ms = |n: u64| t + Duration::from_millis(n);
        g.pointer_down(500.0, 300.0);
        g.pointer_move(540.0, 300.0, ms(10));
        g.pointer_move(580.0, 300.0, ms(20));
        g.pointer_up(580.0, 300.0, ms(200)); // sample older than 100 ms
        assert!(!g.animating());
        g.pointer_down(500.0, 300.0);
        g.pointer_move(540.0, 300.0, ms(310));
        g.pointer_move(580.0, 300.0, ms(320));
        g.pointer_up(580.0, 300.0, ms(330));
        assert!(g.animating());
        assert!(!g.tick(ms(600))); // 270 ms frame: cancelled
        assert_eq!(g.highlighted(), None);
        // Hiding stops a flick (and its landing) and, separately, a zoom animation.
        assert!(g.start_kinetic(800.0, 0.0, ms(700)));
        g.hidden();
        assert!(!g.animating() && !g.tick(ms(716)));
        assert_eq!(g.highlighted(), None);
        g.zoom_in(ms(800));
        g.hidden();
        assert!(!g.animating());
    }

    #[test]
    fn taps_activate_stations_then_countries_and_catching_a_flick_suppresses_one() {
        let mut g = globe();
        g.set_stations(vec![station("x", -15.78, -47.93), station("y", -15.78, -47.93)]);
        g.camera = Camera { latitude: -15.0, longitude: -50.0, scale: 1.0 };
        g.layout();
        let p = at(&g, -15.78, -47.93);
        g.pointer_down(p.0 + 5.0, p.1);
        // Same spot twice: ties go to the later station.
        match &g.pointer_up(p.0 + 5.0, p.1, Instant::now())[..] {
            [Event::StationActivated(s)] => assert_eq!(s.uuid, "y"),
            other => panic!("{other:?}"),
        }
        let manaus = at(&g, -3.1, -60.0);
        g.pointer_down(manaus.0, manaus.1);
        assert_eq!(
            g.pointer_up(manaus.0, manaus.1, Instant::now()),
            [Event::CountryActivated { code: "BR".into(), name: "Brazil".into() }]
        );
        // Ocean and outside the sphere: nothing.
        let ocean = at(&g, -30.0, -20.0);
        g.pointer_down(ocean.0, ocean.1);
        assert!(g.pointer_up(ocean.0, ocean.1, Instant::now()).is_empty());
        g.pointer_down(2.0, 2.0);
        assert!(g.pointer_up(2.0, 2.0, Instant::now()).is_empty());
        // Catch a spinning globe: that tap is swallowed, the next one works.
        let t = Instant::now();
        assert!(g.start_kinetic(800.0, 0.0, t));
        g.pointer_down(manaus.0, manaus.1);
        assert!(!g.animating());
        assert!(g.pointer_up(manaus.0, manaus.1, t).is_empty());
        g.layout();
        let manaus = at(&g, -3.1, -60.0);
        g.pointer_down(manaus.0, manaus.1);
        assert_eq!(g.pointer_up(manaus.0, manaus.1, t).len(), 1);
    }

    #[test]
    fn markers_cull_by_hemisphere_and_viewport_and_hover_follows() {
        let mut g = globe();
        g.set_stations(vec![
            station("front", 18.0, -20.0),
            station("back", -18.0, 160.0),
            station("none", f64::NAN, 0.0),
        ]);
        assert_eq!(g.markers().len(), 2);
        assert!(g.station_under(590.0, 380.0).is_none(), "no hits before the first layout");
        g.layout();
        assert!(g.markers()[0].visible && !g.markers()[1].visible);
        let p = g.markers()[0].screen;
        g.pointer_move(p.0 + 3.0, p.1, Instant::now());
        assert_eq!(g.cursor(), Cursor::Pointing);
        assert_eq!(g.tooltip().unwrap().title, "Radio front");
        g.pointer_leave();
        assert_eq!(g.cursor(), Cursor::Open);
        assert!(g.tooltip().is_none());
    }

    #[test]
    fn zoom_animates_for_180_ms_and_wheel_is_direct() {
        let mut g = globe();
        let t = Instant::now();
        g.zoom_in(t);
        assert!(g.tick(t + Duration::from_millis(90)));
        let mid = g.camera.scale;
        assert!(mid > 1.0 && mid < 1.5 && mid > 1.0 + 0.5 * 0.5, "ease-out runs ahead of linear");
        assert!(!g.tick(t + Duration::from_millis(180)));
        assert_eq!(g.camera.scale, 1.5);
        // A second press mid-animation compounds on the target, not the current scale.
        g.zoom_in(t);
        g.zoom_in(t);
        assert!(!g.tick(t + Duration::from_secs(1)));
        assert!((g.camera.scale - 1.5 * 2.25).abs() < 1e-9);
        g.wheel(120.0);
        assert!((g.camera.scale - 1.5 * 2.25 * (120.0f64 / 720.0).exp()).abs() < 1e-9);
        for _ in 0..40 {
            g.wheel(120.0);
        }
        assert_eq!(g.camera.scale, 24.0);
        assert!(!g.can_zoom_in() && g.can_zoom_out());
        assert!(!g.zoom_in(t).is_empty() && !g.animating());
    }

    #[test]
    fn landing_survives_metadata_refresh_but_not_a_new_selection() {
        let mut g = globe();
        g.set_stations(vec![station("a", 18.0, -20.0)]);
        g.finish_kinetic();
        assert_eq!(g.highlighted(), Some(0));
        g.set_stations(vec![station("z", 0.0, 0.0), station("a", 18.0, -20.0)]);
        assert_eq!(g.highlighted(), Some(1));
        g.set_selected("z");
        assert_eq!(g.highlighted(), None);
        assert_eq!(g.selected(), Some(0));
    }
}
