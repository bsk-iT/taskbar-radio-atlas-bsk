//! Bundled map data and the globe math ported from the original `RadioModel.js`.

use std::collections::HashMap;
use std::sync::LazyLock;

/// Lowercase country name, alias or code → Radio Browser country code (`assets/country-search.json`).
static COUNTRY_SEARCH: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../assets/country-search.json")).unwrap_or_default());

/// Country code for a search query, matched on the trimmed lowercase text like the original
/// `radio-fetch` and the panel's local preview.
pub fn search_country_code(query: &str) -> Option<&'static str> {
    COUNTRY_SEARCH.get(&query.trim().to_lowercase()).map(String::as_str)
}

pub type Ring = Vec<[f64; 2]>;
pub type Polygon = Vec<Ring>;
#[derive(Clone, Debug)]
pub struct Country {
    pub name: String,
    pub code: String,
    pub polygons: Vec<Polygon>,
}

pub fn countries() -> &'static [Country] {
    static DATA: LazyLock<Vec<Country>> = LazyLock::new(|| {
        let mut bytes = &include_bytes!(concat!(env!("OUT_DIR"), "/countries.bin"))[..];
        fn number(bytes: &mut &[u8]) -> usize {
            let (head, tail) = bytes.split_at(4);
            *bytes = tail;
            u32::from_le_bytes(head.try_into().expect("embedded number")) as usize
        }
        fn text(bytes: &mut &[u8]) -> String {
            let length = number(bytes);
            let (head, tail) = bytes.split_at(length);
            *bytes = tail;
            String::from_utf8(head.to_vec()).expect("embedded text")
        }
        fn coordinate(bytes: &mut &[u8]) -> f64 {
            let (head, tail) = bytes.split_at(4);
            *bytes = tail;
            f32::from_le_bytes(head.try_into().expect("embedded coordinate")) as f64
        }
        (0..number(&mut bytes))
            .map(|_| {
                let name = text(&mut bytes);
                let code = text(&mut bytes);
                let polygons = (0..number(&mut bytes))
                    .map(|_| {
                        (0..number(&mut bytes))
                            .map(|_| {
                                (0..number(&mut bytes))
                                    .map(|_| [coordinate(&mut bytes), coordinate(&mut bytes)])
                                    .collect()
                            })
                            .collect()
                    })
                    .collect();
                Country { name, code, polygons }
            })
            .collect()
    });
    &DATA
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Location {
    pub latitude: f64,
    pub longitude: f64,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

pub fn wrap_longitude(value: f64) -> f64 {
    (value + 180.0).rem_euclid(360.0) - 180.0
}

pub fn project(latitude: f64, longitude: f64, centre_latitude: f64, centre_longitude: f64) -> Point {
    let phi = latitude.to_radians();
    let lambda = wrap_longitude(longitude - centre_longitude).to_radians();
    let phi0 = centre_latitude.to_radians();
    Point {
        x: phi.cos() * lambda.sin(),
        y: phi0.cos() * phi.sin() - phi0.sin() * phi.cos() * lambda.cos(),
        z: phi0.sin() * phi.sin() + phi0.cos() * phi.cos() * lambda.cos(),
    }
}

pub fn unproject(x: f64, y: f64, centre_latitude: f64, centre_longitude: f64) -> Option<Location> {
    let rho = x * x + y * y;
    if rho > 1.0 {
        return None;
    }
    let z = (1.0 - rho).max(0.0).sqrt();
    let phi = centre_latitude.to_radians();
    Some(Location {
        latitude: (y * phi.cos() + z * phi.sin()).asin().to_degrees(),
        longitude: wrap_longitude(
            (centre_longitude.to_radians() + x.atan2(z * phi.cos() - y * phi.sin())).to_degrees(),
        ),
    })
}

pub fn point_in_ring(longitude: f64, latitude: f64, ring: &[[f64; 2]]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut previous = ring.len() - 1;
    for (i, &[x, y]) in ring.iter().enumerate() {
        let [px, py] = ring[previous];
        if (y > latitude) != (py > latitude) && longitude < (px - x) * (latitude - y) / (py - y) + x {
            inside = !inside;
        }
        previous = i;
    }
    inside
}
pub fn point_in_polygon(longitude: f64, latitude: f64, polygon: &[Ring]) -> bool {
    polygon.first().is_some_and(|ring| point_in_ring(longitude, latitude, ring))
        && !polygon.iter().skip(1).any(|ring| point_in_ring(longitude, latitude, ring))
}
pub fn country_at(features: &[Country], latitude: f64, longitude: f64) -> Option<&Country> {
    features.iter().find(|country| country.polygons.iter().any(|p| point_in_polygon(longitude, latitude, p)))
}

fn best_polygon(features: &[Country], code: &str) -> Option<(Polygon, f64, f64, f64)> {
    let feature = features.iter().find(|c| c.code.eq_ignore_ascii_case(code))?;
    let mut best = None;
    let mut best_area = 0.0;
    for polygon in &feature.polygons {
        let Some(ring) = polygon.first() else {
            continue;
        };
        if ring.len() < 3 {
            continue;
        }
        let mut points: Ring = Vec::with_capacity(ring.len());
        for &[mut x, y] in ring {
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            if let Some(previous) = points.last() {
                while x - previous[0] > 180.0 {
                    x -= 360.0;
                }
                while x - previous[0] < -180.0 {
                    x += 360.0;
                }
            }
            points.push([x, y]);
        }
        if points.len() < 3 {
            continue;
        }
        let mut cross_sum = 0.0;
        let mut x_sum = 0.0;
        let mut y_sum = 0.0;
        for i in 0..points.len() {
            let a = points[(i + points.len() - 1) % points.len()];
            let b = points[i];
            let cross = a[0] * b[1] - b[0] * a[1];
            cross_sum += cross;
            x_sum += (a[0] + b[0]) * cross;
            y_sum += (a[1] + b[1]) * cross;
        }
        if cross_sum.abs() > best_area {
            best_area = cross_sum.abs();
            let mut result = vec![points];
            result.extend_from_slice(&polygon[1..]);
            best = Some((result, cross_sum, x_sum, y_sum));
        }
    }
    best
}

pub fn country_centre(features: &[Country], code: &str) -> Option<Location> {
    let (_, area, x, y) = best_polygon(features, code)?;
    if area.abs() < 1e-9 {
        return None;
    }
    Some(Location { latitude: y / (3.0 * area), longitude: wrap_longitude(x / (3.0 * area)) })
}

#[derive(Clone, Debug)]
pub struct EstimateRegion {
    pub polygon: Polygon,
    pub minimum_longitude: f64,
    pub maximum_longitude: f64,
    pub minimum_latitude: f64,
    pub maximum_latitude: f64,
}
pub fn country_estimate_region(features: &[Country], code: &str) -> Option<EstimateRegion> {
    let (polygon, _, _, _) = best_polygon(features, code)?;
    let mut region = EstimateRegion {
        polygon,
        minimum_longitude: f64::INFINITY,
        maximum_longitude: f64::NEG_INFINITY,
        minimum_latitude: f64::INFINITY,
        maximum_latitude: f64::NEG_INFINITY,
    };
    for &[x, y] in &region.polygon[0] {
        region.minimum_longitude = region.minimum_longitude.min(x);
        region.maximum_longitude = region.maximum_longitude.max(x);
        region.minimum_latitude = region.minimum_latitude.min(y);
        region.maximum_latitude = region.maximum_latitude.max(y);
    }
    Some(region)
}
fn estimate(region: &EstimateRegion, key: &str) -> Option<Location> {
    let mut seed = 2_166_136_261_u32;
    for c in key.encode_utf16() {
        seed = (seed ^ u32::from(c)).wrapping_mul(16_777_619);
    }
    let mut random = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(seed) / 4_294_967_296.0
    };
    for _ in 0..96 {
        let longitude = region.minimum_longitude + random() * (region.maximum_longitude - region.minimum_longitude);
        let latitude = region.minimum_latitude + random() * (region.maximum_latitude - region.minimum_latitude);
        if point_in_polygon(longitude, latitude, &region.polygon) {
            return Some(Location { latitude, longitude: wrap_longitude(longitude) });
        }
    }
    None
}
pub fn estimated_country_location(features: &[Country], code: &str, key: &str) -> Option<Location> {
    let region = country_estimate_region(features, code)?;
    let upper = code.to_uppercase();
    estimate(&region, if key.is_empty() { &upper } else { key }).or_else(|| country_centre(features, code))
}

pub fn merge_geo_stations(
    primary: &[crate::model::Station],
    secondary: &[crate::model::Station],
    features: &[Country],
) -> Vec<crate::model::Station> {
    let mut regions = HashMap::new();
    crate::model::merge_stations(primary, secondary, Some(5500))
        .into_iter()
        .filter_map(|mut station| {
            if station.latitude.is_none() || station.longitude.is_none() {
                let code = station.country_code.to_uppercase();
                let region =
                    regions.entry(code.clone()).or_insert_with(|| country_estimate_region(features, &code)).as_ref()?;
                let key = if station.uuid.is_empty() { &code } else { &station.uuid };
                let location = estimate(region, key).or_else(|| country_centre(features, &code))?;
                station.latitude = Some(location.latitude);
                station.longitude = Some(location.longitude);
                station.estimated_location = true;
            }
            Some(station)
        })
        .collect()
}

pub fn station_position(
    station: &crate::model::Station,
    width: f64,
    height: f64,
    scale: f64,
    centre_latitude: f64,
    centre_longitude: f64,
) -> Option<Point> {
    let point = project(station.latitude?, station.longitude?, centre_latitude, centre_longitude);
    if point.z < 0.0 {
        return None;
    }
    let radius = width.min(height) * 0.44 * scale;
    Some(Point { x: width / 2.0 + point.x * radius, y: height / 2.0 - point.y * radius, z: point.z })
}
pub fn nearest_visible_station<'a>(
    stations: &'a [crate::model::Station],
    centre_latitude: f64,
    centre_longitude: f64,
    excluded_uuid: &str,
    width: f64,
    height: f64,
    scale: f64,
) -> Option<&'a crate::model::Station> {
    let constrain =
        width.is_finite() && width > 0.0 && height.is_finite() && height > 0.0 && scale.is_finite() && scale > 0.0;
    let mut nearest = None;
    let mut preferred = None;
    let mut depth = f64::NEG_INFINITY;
    let mut preferred_depth = f64::NEG_INFINITY;
    for station in stations {
        let (Some(lat), Some(lon)) = (station.latitude, station.longitude) else {
            continue;
        };
        if !lat.is_finite() || !lon.is_finite() {
            continue;
        }
        let p = project(lat, lon, centre_latitude, centre_longitude);
        if !p.z.is_finite() || p.z < 0.0 {
            continue;
        }
        let radius = width.min(height) * 0.44 * scale;
        let x = width / 2.0 + p.x * radius;
        let y = height / 2.0 - p.y * radius;
        if constrain && (x < 0.0 || x > width || y < 0.0 || y > height) {
            continue;
        }
        if p.z > depth {
            nearest = Some(station);
            depth = p.z;
        }
        if station.uuid != excluded_uuid && p.z > preferred_depth {
            preferred = Some(station);
            preferred_depth = p.z;
        }
    }
    preferred.or(nearest)
}
// Match the original hit-test inputs without coupling callers to a viewport type.
#[allow(clippy::too_many_arguments)]
pub fn station_at(
    stations: &[crate::model::Station],
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    centre_latitude: f64,
    centre_longitude: f64,
    hit_radius: f64,
) -> Option<&crate::model::Station> {
    let mut nearest = None;
    let mut distance = if hit_radius == 0.0 { 12.0 } else { hit_radius };
    for station in stations {
        let Some(point) = station_position(station, width, height, scale, centre_latitude, centre_longitude) else {
            continue;
        };
        let candidate = ((point.x - x).powi(2) + (point.y - y).powi(2)).sqrt();
        if candidate > distance {
            continue;
        }
        nearest = Some(station);
        distance = candidate;
    }
    nearest
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Velocity {
    pub x: f64,
    pub y: f64,
    pub speed: f64,
    pub active: bool,
}
pub fn limit_kinetic_velocity(x: f64, y: f64, maximum_speed: f64) -> Velocity {
    if !x.is_finite() || !y.is_finite() || !maximum_speed.is_finite() || maximum_speed <= 0.0 {
        return Velocity::default();
    }
    let speed = (x * x + y * y).sqrt();
    if !speed.is_finite() || speed <= 0.0 {
        return Velocity::default();
    }
    let ratio = (maximum_speed / speed).min(1.0);
    Velocity { x: x * ratio, y: y * ratio, speed: speed.min(maximum_speed), active: false }
}
pub fn kinetic_launch_velocity(x: f64, y: f64, minimum_speed: f64, maximum_speed: f64) -> Velocity {
    let mut velocity = limit_kinetic_velocity(x, y, maximum_speed);
    velocity.active = velocity.speed >= if minimum_speed.is_nan() { 0.0 } else { minimum_speed.max(0.0) };
    if !velocity.active {
        velocity.x = 0.0;
        velocity.y = 0.0;
    }
    velocity
}
pub fn kinetic_release_velocity(
    native_x: f64,
    native_y: f64,
    sampled_x: f64,
    sampled_y: f64,
    age: f64,
    maximum_age: f64,
) -> Velocity {
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    let (nx, ny, sx, sy) = (finite(native_x), finite(native_y), finite(sampled_x), finite(sampled_y));
    let native_speed = (nx * nx + ny * ny).sqrt();
    let sampled_speed = (sx * sx + sy * sy).sqrt();
    let max_age = if maximum_age.is_nan() { 0.0 } else { maximum_age.max(0.0) };
    if age.is_finite()
        && age >= 0.0
        && age <= max_age
        && sampled_speed > native_speed
        && (native_speed == 0.0 || nx * sx + ny * sy > 0.0)
    {
        Velocity { x: sx, y: sy, speed: sampled_speed, active: sampled_speed > 0.0 }
    } else {
        Velocity { x: nx, y: ny, speed: native_speed, active: native_speed > 0.0 }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KineticState {
    pub longitude: f64,
    pub latitude: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub active: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct KineticOptions {
    pub deceleration: f64,
    pub scale: f64,
    pub longitude_sensitivity: f64,
    pub latitude_sensitivity: f64,
    pub minimum_latitude: f64,
    pub maximum_latitude: f64,
}
pub fn advance_kinetic_rotation(state: KineticState, elapsed: f64, options: KineticOptions) -> KineticState {
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    let (longitude, latitude, vx, vy) =
        (finite(state.longitude), finite(state.latitude), finite(state.velocity_x), finite(state.velocity_y));
    let speed = (vx * vx + vy * vy).sqrt();
    if !speed.is_finite() || speed <= 0.0 || !elapsed.is_finite() || elapsed <= 0.0 {
        return KineticState {
            longitude: wrap_longitude(longitude),
            latitude,
            velocity_x: vx,
            velocity_y: vy,
            active: speed > 0.0,
        };
    }
    let deceleration = finite(options.deceleration).max(0.0);
    let time = if deceleration > 0.0 { elapsed.min(speed / deceleration) } else { elapsed };
    let next_speed = (speed - deceleration * time).max(0.0);
    let distance = (speed + next_speed) * time / 2.0;
    let scale = if options.scale.is_finite() && options.scale > 0.0 { options.scale } else { 1.0 };
    let min = if options.minimum_latitude.is_finite() { options.minimum_latitude } else { -78.0 };
    let max = if options.maximum_latitude.is_finite() { options.maximum_latitude } else { 78.0 };
    let next_latitude =
        crate::model::clamp(latitude + vy / speed * distance * finite(options.latitude_sensitivity) / scale, min, max);
    let next_x = vx / speed * next_speed;
    let mut next_y = vy / speed * next_speed;
    if (next_latitude >= max && next_y > 0.0) || (next_latitude <= min && next_y < 0.0) {
        next_y = 0.0;
    }
    KineticState {
        longitude: wrap_longitude(longitude - vx / speed * distance * finite(options.longitude_sensitivity) / scale),
        latitude: next_latitude,
        velocity_x: next_x,
        velocity_y: next_y,
        active: (next_x * next_x + next_y * next_y).sqrt() > 1e-9,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geo_map_and_projection() {
        let map = countries();
        assert_eq!(map.len(), 177);
        assert_eq!(map.iter().flat_map(|c| &c.polygons).flat_map(|p| p.iter()).map(Vec::len).sum::<usize>(), 10_654);
        assert_eq!(country_at(map, -15.78, -47.93).map(|c| c.code.as_str()), Some("BR"));
        assert_ne!(country_at(map, -29.31, 27.48).map(|c| c.code.as_str()), Some("ZA"));
        assert_eq!(country_at(map, -16.4, 179.8).map(|c| c.code.as_str()), Some("FJ"));
        assert!(map.iter().filter(|c| c.code == "CY").count() > 1);
        assert!(map.iter().filter(|c| c.code == "SO").count() > 1);
        let location = unproject(0.25, -0.2, 20.0, -30.0).expect("inside");
        let point = project(location.latitude, location.longitude, 20.0, -30.0);
        assert!((point.x - 0.25).abs() < 1e-9 && (point.y + 0.2).abs() < 1e-9);
        assert_eq!(estimated_country_location(map, "BR", "uuid"), estimated_country_location(map, "BR", "uuid"));
        assert!(!kinetic_launch_velocity(119.0, 0.0, 120.0, 2400.0).active);
        assert_eq!(kinetic_launch_velocity(3000.0, 4000.0, 120.0, 2400.0).x, 1440.0);
        let feature = Country {
            name: "test".into(),
            code: "XY".into(),
            polygons: vec![vec![vec![[10.0, 20.0], [20.0, 20.0], [20.0, 30.0], [10.0, 30.0], [10.0, 20.0]]]],
        };
        let estimated = estimated_country_location(&[feature], "XY", "station-😀").expect("estimate");
        assert!((estimated.latitude - 28.959900161717087).abs() < 1e-12);
        assert!((estimated.longitude - 12.313642990775406).abs() < 1e-12);
        let released = kinetic_release_velocity(60.0, 20.0, -300.0, -40.0, 20.0, 100.0);
        assert_eq!((released.x, released.y), (60.0, 20.0));
        let state = KineticState { velocity_x: 600.0, ..KineticState::default() };
        let options = KineticOptions {
            deceleration: 1800.0,
            scale: 1.0,
            longitude_sensitivity: 0.22,
            latitude_sensitivity: 0.18,
            minimum_latitude: -78.0,
            maximum_latitude: 78.0,
        };
        let stopped = advance_kinetic_rotation(state, 1.0, options);
        assert!(!stopped.active);
        assert!((stopped.longitude + 22.0).abs() < 1e-9);
    }
}
